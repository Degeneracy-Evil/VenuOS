//! Process CPU accounting and process-owned timer tables.

use alloc::sync::Arc;
#[cfg(target_arch = "aarch64")]
use alloc::sync::Weak;
#[cfg(target_arch = "aarch64")]
use core::sync::atomic::AtomicUsize;
use core::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use ax_memory_addr::PAGE_SIZE_4K;
use ax_runtime::{hal::time::TimeValue, task::runtime::service::SchedulerTickGate};
use linux_raw_sys::general::{RLIMIT_CPU, RLIMIT_RTTIME};

use super::{
    AlarmChange, AlarmToken, CpuTimeDelta, ITimerSetting, ITimerType, PendingTimerActions,
    PosixTimerTable, ProcessCpuTime, ProcessCpuTimeAccounting, ProcessCpuTimeSnapshot, ProcessData,
    ProcessTimerManager, ProcessUsage, SetITimerOutcome, get_task_by_number,
};
use crate::sync::{Mutex, RawSpinLock};

const CPU_INTERVAL_TIMER_MASK: u8 =
    (1 << ITimerType::Virtual as usize) | (1 << ITimerType::Prof as usize);

#[derive(Default)]
struct IoAccounting {
    calls: [AtomicU64; 2],
    chars: [AtomicU64; 2],
    storage: [AtomicU64; 3],
}

/// Accounting state and timer tables shared by a thread group.
pub(super) struct ProcessAccountingState {
    pub(super) started_ns: u64,
    io: IoAccounting,
    children_cpu_time: RawSpinLock<(TimeValue, TimeValue)>,
    children_min_flt: AtomicU64,
    children_max_rss_kb: AtomicU64,
    process_cpu_time: ProcessCpuTimeAccounting,
    /// User page faults dispatched for this process. VenuOS does not yet
    /// distinguish faults that need storage I/O, so all faults are reported
    /// as minor faults.
    page_faults: AtomicU64,
    interval_timers: Mutex<ProcessTimerManager>,
    active_interval_timers: AtomicU8,
    #[cfg(target_arch = "aarch64")]
    perf_scheduler_tick_users: AtomicUsize,
    scheduler_tick_gate: Arc<SchedulerTickGate>,
    realtime_tick_gate: Arc<SchedulerTickGate>,
    /// Serializes source observation with scheduler gate publication.
    scheduler_tick_publish: RawSpinLock<()>,
    posix_timers: Arc<PosixTimerTable>,
}

impl ProcessAccountingState {
    pub(super) fn new() -> Self {
        Self {
            started_ns: ax_runtime::hal::time::monotonic_time_nanos(),
            io: IoAccounting::default(),
            children_cpu_time: RawSpinLock::new((TimeValue::ZERO, TimeValue::ZERO)),
            children_min_flt: AtomicU64::new(0),
            children_max_rss_kb: AtomicU64::new(0),
            process_cpu_time: ProcessCpuTimeAccounting::new(),
            page_faults: AtomicU64::new(0),
            interval_timers: Mutex::new(ProcessTimerManager::new()),
            active_interval_timers: AtomicU8::new(0),
            #[cfg(target_arch = "aarch64")]
            perf_scheduler_tick_users: AtomicUsize::new(0),
            scheduler_tick_gate: Arc::new(SchedulerTickGate::new()),
            realtime_tick_gate: Arc::new(SchedulerTickGate::new()),
            scheduler_tick_publish: RawSpinLock::new(()),
            posix_timers: Arc::new(PosixTimerTable::default()),
        }
    }
}

impl ProcessData {
    pub(crate) fn record_io_call(&self, write: bool, bytes: u64) {
        let io = &self.accounting.io;
        let index = usize::from(write);
        io.calls[index].fetch_add(1, Ordering::Relaxed);
        if bytes != 0 {
            io.chars[index].fetch_add(bytes, Ordering::Relaxed);
        }
    }

    pub(super) fn record_cache_io(&self, read: usize, dirtied: usize, cancelled: usize) {
        let storage = &self.accounting.io.storage;
        if cancelled != 0 {
            storage[2].fetch_add(cancelled as u64, Ordering::Relaxed);
        }
        if read != 0 {
            storage[0].fetch_add(read as u64, Ordering::Relaxed);
        }
        if dirtied != 0 {
            storage[1].fetch_add(dirtied as u64, Ordering::Relaxed);
        }
    }

    pub(crate) fn proc_io(&self) -> alloc::string::String {
        let io = &self.accounting.io;
        let load = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        alloc::format!(
            "rchar: {}\nwchar: {}\nsyscr: {}\nsyscw: {}\nread_bytes: {}\nwrite_bytes: \
             {}\ncancelled_write_bytes: {}\n",
            load(&io.chars[0]),
            load(&io.chars[1]),
            load(&io.calls[0]),
            load(&io.calls[1]),
            load(&io.storage[0]),
            load(&io.storage[1]),
            load(&io.storage[2]),
        )
    }

    pub(crate) fn refresh_scheduler_tick_gate(&self) {
        self.accounting.publish_scheduler_tick_gate(
            || {
                let has_cpu_interval_timer = self
                    .accounting
                    .active_interval_timers
                    .load(Ordering::Acquire)
                    & CPU_INTERVAL_TIMER_MASK
                    != 0;
                let has_rttime_watchdog = self.rlimit_current(RLIMIT_RTTIME) != u64::MAX;
                self.accounting
                    .realtime_tick_gate
                    .set_enabled(has_rttime_watchdog);
                let enabled = has_cpu_interval_timer
                    || self.posix_timers().has_cpu_timers()
                    || has_rttime_watchdog
                    || self.rlimit_current(RLIMIT_CPU) != u64::MAX;
                #[cfg(target_arch = "aarch64")]
                let enabled = enabled
                    || self
                        .accounting
                        .perf_scheduler_tick_users
                        .load(Ordering::Acquire)
                        != 0;
                enabled
            },
            || {},
        );
    }

    fn publish_active_interval_timers(&self, mask: u8) {
        self.accounting
            .active_interval_timers
            .store(mask, Ordering::Release);
        self.refresh_scheduler_tick_gate();
    }

    pub(crate) fn publish_cpu_limits(&self) {
        self.refresh_scheduler_tick_gate();
    }

    pub(crate) fn realtime_tick_gate(&self) -> Arc<SchedulerTickGate> {
        self.refresh_scheduler_tick_gate();
        Arc::clone(&self.accounting.realtime_tick_gate)
    }

    pub(crate) fn scheduler_tick_gate(&self) -> Arc<SchedulerTickGate> {
        Arc::clone(&self.accounting.scheduler_tick_gate)
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn acquire_perf_scheduler_tick(self: &Arc<Self>) -> PerfSchedulerTickLease {
        self.accounting
            .perf_scheduler_tick_users
            .fetch_add(1, Ordering::AcqRel);
        self.refresh_scheduler_tick_gate();
        PerfSchedulerTickLease {
            process: Arc::downgrade(self),
        }
    }

    pub(crate) fn record_cpu_time_transition(&self, transition: impl FnOnce() -> CpuTimeDelta) {
        self.accounting.process_cpu_time.record_transition(|| {
            let delta = transition();
            let (user, system) = delta.runtime_split();
            if user != 0 || system != 0 {
                self.cgroup.account_cpu(user, system);
            }
            delta
        });
    }

    /// Returns accumulated CPU time of waited children.
    pub fn children_cpu_time(&self) -> (TimeValue, TimeValue) {
        *self.accounting.children_cpu_time.lock_irqsave()
    }

    /// Returns accumulated minor page faults of waited children.
    pub fn children_min_flt(&self) -> u64 {
        self.accounting.children_min_flt.load(Ordering::Relaxed)
    }

    /// Returns the peak resident set of waited children in KiB.
    pub fn children_max_rss_kb(&self) -> u64 {
        self.accounting.children_max_rss_kb.load(Ordering::Relaxed)
    }

    /// Adds a reaped child's resource usage to this process.
    pub fn add_child_usage(&self, usage: ProcessUsage) {
        let mut time = self.accounting.children_cpu_time.lock_irqsave();
        let cpu_time = usage.cpu_time();
        time.0 += cpu_time.user();
        time.1 += cpu_time.system();
        drop(time);
        self.accounting
            .children_min_flt
            .fetch_add(usage.min_flt(), Ordering::Relaxed);
        self.accounting
            .children_max_rss_kb
            .fetch_max(usage.max_rss_kb(), Ordering::Relaxed);
    }

    /// Charges one user page fault to this process.
    pub fn record_page_fault(&self) {
        self.accounting.page_faults.fetch_add(1, Ordering::Relaxed);
    }

    /// Returns the number of user page faults dispatched for this process.
    pub fn page_fault_count(&self) -> u64 {
        self.accounting.page_faults.load(Ordering::Relaxed)
    }

    /// Captures this process's current resource usage.
    pub fn usage(&self) -> ProcessUsage {
        let (utime, stime) = self.cpu_time();
        let max_rss_kb = self
            .pin_aspace()
            .map(|mm| mm.lock().resident_hiwater_pages() * (PAGE_SIZE_4K as u64 / 1024))
            .unwrap_or(0);
        self.wait_usage(ProcessCpuTime::new(utime, stime), max_rss_kb)
    }

    /// wait4 and waitid report RUSAGE_BOTH. Fold in only descendants
    /// already reaped by this process, preserving the largest individual RSS.
    pub(crate) fn wait_usage(&self, own: ProcessCpuTime, peak: u64) -> ProcessUsage {
        let (cutime, cstime) = self.children_cpu_time();
        ProcessUsage::new(
            ProcessCpuTime::new(
                own.user().saturating_add(cutime),
                own.system().saturating_add(cstime),
            ),
            peak.max(self.children_max_rss_kb()),
            self.page_fault_count()
                .saturating_add(self.children_min_flt()),
            0,
        )
    }

    pub(crate) fn cpu_time_snapshot(&self) -> ProcessCpuTimeSnapshot {
        self.accounting
            .process_cpu_time
            .snapshot_with_live(|_now_ns| {
                self.proc
                    .threads()
                    .into_iter()
                    .filter_map(|tid| get_task_by_number(tid).ok())
                    .fold(CpuTimeDelta::ZERO, |total, task| {
                        let thread = task.as_thread();
                        total.add(
                            thread
                                .cpu_time()
                                .unpublished_delta(thread.scheduler_runtime_ns()),
                        )
                    })
            })
    }

    pub(crate) fn scheduler_tick_cpu_time_snapshot(&self) -> ProcessCpuTimeSnapshot {
        self.accounting.process_cpu_time.snapshot_committed()
    }

    /// Returns process-wide user and system CPU time.
    pub fn cpu_time(&self) -> (TimeValue, TimeValue) {
        self.cpu_time_snapshot().output()
    }

    pub(crate) fn has_active_interval_timers(&self) -> bool {
        self.accounting
            .active_interval_timers
            .load(Ordering::Acquire)
            != 0
    }

    pub(crate) fn has_active_cpu_interval_timers(&self) -> bool {
        self.accounting
            .active_interval_timers
            .load(Ordering::Acquire)
            & CPU_INTERVAL_TIMER_MASK
            != 0
    }

    pub(crate) fn poll_interval_timers(
        &self,
        snapshot: ProcessCpuTimeSnapshot,
        token: Option<&AlarmToken>,
    ) -> Option<PendingTimerActions> {
        if !self.has_active_interval_timers() {
            return None;
        }

        let mut timers = self.accounting.interval_timers.lock();
        let pending = match token {
            Some(token) => timers.poll_for_alarm(snapshot, token),
            None => timers.poll(snapshot),
        };
        self.publish_active_interval_timers(timers.active_mask());
        Some(pending)
    }

    pub(crate) fn poll_cpu_interval_timers(
        &self,
        snapshot: ProcessCpuTimeSnapshot,
    ) -> Option<PendingTimerActions> {
        if !self.has_active_cpu_interval_timers() {
            return None;
        }

        let mut timers = self.accounting.interval_timers.lock();
        let pending = timers.poll_cpu(snapshot);
        self.publish_active_interval_timers(timers.active_mask());
        Some(pending)
    }

    pub fn get_interval_timer(&self, timer: ITimerType) -> (TimeValue, TimeValue) {
        let snapshot = self.cpu_time_snapshot();
        self.accounting
            .interval_timers
            .lock()
            .get_itimer(timer, snapshot)
    }

    pub(crate) fn set_interval_timer(
        &self,
        timer: ITimerType,
        interval: TimeValue,
        remaining: TimeValue,
    ) -> SetITimerOutcome {
        let setting = ITimerSetting::new(interval, remaining);
        let snapshot = self.cpu_time_snapshot();
        let mut timers = self.accounting.interval_timers.lock();
        let outcome = timers.set_itimer(timer, setting, snapshot);
        self.publish_active_interval_timers(timers.active_mask());
        outcome
    }

    pub(crate) fn cancel_interval_timer_alarm(&self) -> AlarmChange {
        let mut timers = self.accounting.interval_timers.lock();
        let cancellation = timers.cancel_alarm();
        self.publish_active_interval_timers(0);
        cancellation
    }

    pub fn posix_timers(&self) -> &PosixTimerTable {
        &self.accounting.posix_timers
    }
}

impl ProcessAccountingState {
    fn publish_scheduler_tick_gate(
        &self,
        sources_enabled: impl FnOnce() -> bool,
        before_publish: impl FnOnce(),
    ) {
        // Source changes publish before calling us. Serialize the complete
        // observation/store pair so an older refresh cannot disable a gate
        // that a later interest acquisition has already enabled. This region
        // reads atomics only and never takes timer or scheduler task locks.
        let _publish = self.scheduler_tick_publish.lock_irqsave();
        let enabled = sources_enabled();
        before_publish();
        self.scheduler_tick_gate.set_enabled(enabled);
    }
}

/// RAII interest keeping scheduler-tick task work enabled for PMU rotation.
#[derive(Debug)]
#[cfg(target_arch = "aarch64")]
pub(crate) struct PerfSchedulerTickLease {
    process: Weak<ProcessData>,
}

#[cfg(target_arch = "aarch64")]
impl Drop for PerfSchedulerTickLease {
    fn drop(&mut self) {
        let Some(process) = self.process.upgrade() else {
            return;
        };
        let previous = process
            .accounting
            .perf_scheduler_tick_users
            .fetch_sub(1, Ordering::AcqRel);
        assert!(previous > 0, "perf scheduler-tick interest underflow");
        process.refresh_scheduler_tick_gate();
    }
}

#[cfg(all(test, axtest))]
mod tests {
    #[axtest::axtest]
    fn tick_gate_source_snapshot_and_publication_are_one_transaction() {
        let accounting = super::ProcessAccountingState::new();
        let intervened = core::cell::Cell::new(false);
        accounting.publish_scheduler_tick_gate(
            || false,
            || {
                // A competing refresher must not publish a newer enabled state
                // between this caller's source snapshot and its disabled store.
                if let Some(_other_publisher) = accounting.scheduler_tick_publish.try_lock_irqsave()
                {
                    accounting.scheduler_tick_gate.set_enabled(true);
                    intervened.set(true);
                }
            },
        );
        assert!(
            !intervened.get(),
            "stale tick refresh can overwrite a newer publication"
        );
    }
}
