//! `sched:*` tracepoints.
//!
//! `sched_switch` is fired by the runtime's allocation-free scheduler trace
//! hook after `ax-task` commits a context-switch decision.
//!
//! The other two `sched:*` events are defined next to their emission sites
//! rather than here: `sched_process_fork` in `crate::syscall::task::clone`
//! and `sched_process_exit` in `crate::task::ops`. Registration is by link
//! section, so their physical location does not affect discovery.

use alloc::{boxed::Box, vec::Vec};
use core::{
    cell::UnsafeCell,
    mem::MaybeUninit,
    sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

use ax_lazyinit::LazyInit;
use ax_runtime::task::runtime::switch::{SchedSwitchRecord, SchedWakeRecord};

use super::sched_filter::should_defer_sched_switch;
use crate::task::try_current_user_irq_view;

const DEFERRED_RING_CAPACITY: usize = 16384;
const DEFERRED_DRAIN_BATCH: usize = 64;
const TASK_COMM_LEN: usize = 16;
static NATIVE_CAPTURE: AtomicBool = AtomicBool::new(false);
static DRAIN_LOCK: crate::sync::Mutex<()> = crate::sync::Mutex::new(());

#[derive(Clone, Copy)]
enum DiagnosticRecord {
    Switch(SchedSwitchRecord),
    Wake(SchedWakeRecord),
    Cpu(super::cpu::CpuSampleRecord),
}

#[derive(Clone, Copy)]
struct DeferredSchedSwitch {
    record: DiagnosticRecord,
    pid: u32,
    comm_len: u8,
    comm: [u8; TASK_COMM_LEN],
    pid_tgid: u64,
}

impl DeferredSchedSwitch {
    fn capture(record: DiagnosticRecord) -> Self {
        let mut comm = [0; TASK_COMM_LEN];
        let (pid, comm_len) = try_current_user_irq_view().map_or((0, 0), |task| {
            let len = task.copy_comm(&mut comm).unwrap_or(0);
            (task.tid(), len as u8)
        });
        Self {
            pid_tgid: try_current_user_irq_view().map_or(0, |task| task.pid_tgid()),
            record,
            pid,
            comm_len,
            comm,
        }
    }
}

struct DeferredSchedRing {
    head: AtomicUsize,
    tail: AtomicUsize,
    replayed: AtomicUsize,
    slots: Box<[UnsafeCell<MaybeUninit<DeferredSchedSwitch>>]>,
}

impl DeferredSchedRing {
    fn new() -> Self {
        Self {
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            replayed: AtomicUsize::new(0),
            // Allocate slots directly on the heap: an embedded array would
            // require a multi-megabyte intermediate on unoptimized stacks.
            slots: (0..DEFERRED_RING_CAPACITY)
                .map(|_| UnsafeCell::new(MaybeUninit::uninit()))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        }
    }

    fn push(&self, record: DeferredSchedSwitch) -> bool {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head.wrapping_sub(tail) >= DEFERRED_RING_CAPACITY {
            return false;
        }
        unsafe {
            // Each logical CPU is the sole producer for its ring. The consumer
            // cannot read this slot until the Release head publication below.
            (*self.slots[head % DEFERRED_RING_CAPACITY].get()).write(record);
        }
        self.head.store(head.wrapping_add(1), Ordering::Release);
        true
    }

    fn pop(&self) -> Option<DeferredSchedSwitch> {
        let tail = self.tail.load(Ordering::Relaxed);
        if tail == self.head.load(Ordering::Acquire) {
            return None;
        }
        let record = unsafe {
            // Acquire observation of head makes the producer's initialized
            // slot visible. DRAIN_LOCK serializes the worker and descriptor consumers.
            (*self.slots[tail % DEFERRED_RING_CAPACITY].get()).assume_init_read()
        };
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Some(record)
    }

    fn has_pending(&self) -> bool {
        self.tail.load(Ordering::Relaxed) != self.head.load(Ordering::Acquire)
    }
}

// SAFETY: one IRQ-disabled scheduler producer owns each indexed ring and the
// DRAIN_LOCK serializes the deferred worker and native reader tail updates.
// Release/Acquire publication
// excludes overlapping access to every slot.
unsafe impl Sync for DeferredSchedRing {}

static DEFERRED_RINGS: LazyInit<Box<[DeferredSchedRing]>> = LazyInit::new();
static DEFERRED_DROPPED: AtomicU64 = AtomicU64::new(0);
static DRAIN_CPU_CURSOR: AtomicUsize = AtomicUsize::new(0);

struct ReplayIdentity {
    active: AtomicBool,
    owner: AtomicU64,
    pid: AtomicU32,
    comm_len: AtomicU8,
    comm: [AtomicU8; TASK_COMM_LEN],
}

impl ReplayIdentity {
    const fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            owner: AtomicU64::new(0),
            pid: AtomicU32::new(0),
            comm_len: AtomicU8::new(0),
            comm: [const { AtomicU8::new(0) }; TASK_COMM_LEN],
        }
    }

    fn belongs_to_current(&self) -> bool {
        if !self.active.load(Ordering::Acquire) || ax_runtime::hal::irq::in_irq_context() {
            return false;
        }
        ax_runtime::task::thread::current::current_thread_id()
            .is_ok_and(|thread| thread.as_u64() == self.owner.load(Ordering::Relaxed))
    }
}

static REPLAY_IDENTITY: ReplayIdentity = ReplayIdentity::new();

struct ReplayGuard;

impl ReplayGuard {
    fn begin(record: &DeferredSchedSwitch) -> Option<Self> {
        let owner = ax_runtime::task::thread::current::current_thread_id()
            .ok()?
            .as_u64();
        for (slot, byte) in REPLAY_IDENTITY.comm.iter().zip(record.comm) {
            slot.store(byte, Ordering::Relaxed);
        }
        REPLAY_IDENTITY
            .comm_len
            .store(record.comm_len, Ordering::Relaxed);
        REPLAY_IDENTITY.pid.store(record.pid, Ordering::Relaxed);
        REPLAY_IDENTITY.owner.store(owner, Ordering::Relaxed);
        REPLAY_IDENTITY.active.store(true, Ordering::Release);
        Some(Self)
    }
}

impl Drop for ReplayGuard {
    fn drop(&mut self) {
        REPLAY_IDENTITY.active.store(false, Ordering::Release);
    }
}

pub(super) fn replay_current_pid() -> Option<u32> {
    REPLAY_IDENTITY
        .belongs_to_current()
        .then(|| REPLAY_IDENTITY.pid.load(Ordering::Relaxed))
}

pub(super) fn replay_comm(pid: u32) -> Option<([u8; TASK_COMM_LEN], usize)> {
    if !REPLAY_IDENTITY.belongs_to_current() || REPLAY_IDENTITY.pid.load(Ordering::Relaxed) != pid {
        return None;
    }
    let len = usize::from(REPLAY_IDENTITY.comm_len.load(Ordering::Relaxed));
    if len == 0 || len > TASK_COMM_LEN {
        return None;
    }
    let mut comm = [0; TASK_COMM_LEN];
    for (byte, slot) in comm.iter_mut().zip(&REPLAY_IDENTITY.comm) {
        *byte = slot.load(Ordering::Relaxed);
    }
    Some((comm, len))
}

ax_tracepoint::define_event_trace!(
    sched_switch,
    TP_kops(crate::tracepoint::KernelTraceAux),
    TP_system(sched),
    TP_PROTO(
        prev_tid: u64,
        next_tid: u64,
        prev_state: u32,
        timestamp_ns: u64,
        cpu: u64,
        pid_tgid: u64,
        dropped: u64,
    ),
    TP_STRUCT__entry {
        prev_tid: u64,
        next_tid: u64,
        prev_state: u32,
        context: [u64; 4],
    },
    TP_fast_assign {
        prev_tid: prev_tid,
        next_tid: next_tid,
        prev_state: prev_state,
        context: [timestamp_ns, cpu, pid_tgid, dropped],
    },
    TP_ident(__entry),
    TP_printk({
        alloc::format!(
            "prev_tid={} next_tid={} prev_state={}",
            __entry.prev_tid,
            __entry.next_tid,
            __entry.prev_state,
        )
    })
);

#[cfg(axtest)]
pub(super) fn tracepoint_state_for_test() -> ax_tracepoint::ExtTracePoint<super::KernelTraceAux> {
    fn unused_default_callback() {}

    ax_tracepoint::ExtTracePoint::new(
        &__sched_switch,
        // SAFETY: this test-only erased callback is never dispatched and its
        // original signature is exactly `fn()`.
        alloc::sync::Arc::new(unsafe {
            ax_tracepoint::TraceDefaultFunc::from_erased(unused_default_callback, Box::new(()))
        }),
    )
}

pub(super) fn install() {
    let rings = (0..ax_runtime::hal::cpu_num())
        .map(|_| DeferredSchedRing::new())
        .collect::<Vec<_>>()
        .into_boxed_slice();
    DEFERRED_RINGS.init_once(rings);
    ax_runtime::diagnostics::install_sched_switch_trace_hook(on_sched_switch);
    ax_runtime::diagnostics::install_sched_wake_trace_hook(on_sched_wake);
    super::gate::register(
        &__sched_wakeup,
        ax_runtime::diagnostics::publish_sched_wake_trace_gate,
    );
    super::cpu::install();
    super::gate::register(
        &__sched_switch,
        ax_runtime::diagnostics::publish_sched_switch_trace_gate,
    );
}

pub(super) fn start_worker() -> ax_runtime::task::thread::ThreadHandle {
    crate::task::kernel_thread_builder("sched-switch-trace".into())
        .spawn(|| {
            loop {
                super::TRACE_STATE.sched_notify.wait();
                while drain_deferred(DEFERRED_DRAIN_BATCH, replay_sched_switch) {
                    ax_runtime::task::thread::current::yield_current_cpu().unwrap_or_else(
                        |error| panic!("scheduler trace worker failed to yield: {error}"),
                    );
                }
            }
        })
        .expect("failed to spawn kernel thread")
}

fn on_sched_switch(record: SchedSwitchRecord) -> Option<fn()> {
    if !__sched_switch.key_is_enabled() && !native_capture() {
        return None;
    }
    let worker_ids = [
        super::SCHED_TRACE_WORKER_ID.load(Ordering::Acquire),
        super::TRACE_PIPE_NOTIFY_WORKER_ID.load(Ordering::Acquire),
        super::TRACEPOINT_RECLAIM_WORKER_ID.load(Ordering::Acquire),
    ];
    // Preserve workload edges involving tracing workers but suppress their
    // recursive notification. Timer capture or a later ordinary edge drains them.
    let notify =
        should_defer_sched_switch(true, worker_ids, record.previous_thread, record.next_thread);
    let published = publish_deferred(DeferredSchedSwitch::capture(DiagnosticRecord::Switch(
        record,
    )));
    (published && notify && !native_capture()).then_some(notify_sched_trace_worker as fn())
}

fn notify_sched_trace_worker() {
    super::TRACE_STATE.sched_notify.notify_irq();
}

fn publish_deferred(record: DeferredSchedSwitch) -> bool {
    let Some(rings) = DEFERRED_RINGS.get() else {
        DEFERRED_DROPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    // Every caller pins the executing CPU and excludes local IRQ reentry.
    // A wake may migrate after its timestamp was captured: its source_cpu is
    // event data, not ownership of another CPU's single-producer ring.
    let cpu = ax_runtime::hal::percpu::this_cpu_id();
    let Some(ring) = rings.get(cpu) else {
        DEFERRED_DROPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    if !ring.push(record) {
        DEFERRED_DROPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    true
}

fn drain_deferred(limit: usize, mut consume: impl FnMut(DeferredSchedSwitch)) -> bool {
    let _guard = DRAIN_LOCK.lock();
    if native_capture() {
        return false;
    }
    let Some(rings) = DEFERRED_RINGS.get() else {
        return false;
    };
    if rings.is_empty() || limit == 0 {
        return rings.iter().any(DeferredSchedRing::has_pending);
    }
    let mut start = DRAIN_CPU_CURSOR.load(Ordering::Relaxed) % rings.len();
    let mut drained = 0;
    while drained < limit {
        let mut progressed = false;
        for offset in 0..rings.len() {
            let cpu = (start + offset) % rings.len();
            if let Some(record) = rings[cpu].pop() {
                consume(record);
                rings[cpu].replayed.fetch_add(1, Ordering::Release);
                drained += 1;
                progressed = true;
                start = (cpu + 1) % rings.len();
                if drained == limit {
                    break;
                }
            }
        }
        if !progressed {
            break;
        }
    }
    DRAIN_CPU_CURSOR.store(start, Ordering::Relaxed);
    rings.iter().any(DeferredSchedRing::has_pending)
}

fn replay_sched_switch(record: DeferredSchedSwitch) {
    let Some(_replay) = ReplayGuard::begin(&record) else {
        DEFERRED_DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let dropped = dropped();
    match record.record {
        DiagnosticRecord::Switch(event) => trace_sched_switch(
            event.previous_thread,
            event.next_thread,
            event.reason,
            event.timestamp_ns,
            event.cpu.as_u32() as u64,
            record.pid_tgid,
            dropped,
        ),
        DiagnosticRecord::Wake(event) => trace_sched_wakeup(
            event.thread,
            event.timestamp_ns,
            event.source_cpu as u64,
            event.target_cpu as u64,
            dropped,
        ),
        DiagnosticRecord::Cpu(event) => super::cpu::replay(&event),
    }
}

ax_tracepoint::define_event_trace!(
    sched_wakeup,
    TP_kops(crate::tracepoint::KernelTraceAux),
    TP_system(sched),
    TP_PROTO(thread: u64, timestamp_ns: u64, source_cpu: u64, target_cpu: u64, dropped: u64),
    TP_STRUCT__entry {
        thread: u64,
        timestamp_ns: u64,
        source_cpu: u64,
        target_cpu: u64,
        dropped: u64
    },
    TP_fast_assign {
        thread: thread,
        timestamp_ns: timestamp_ns,
        source_cpu: source_cpu,
        target_cpu: target_cpu,
        dropped: dropped
    },
    TP_ident(__entry),
    TP_printk({
        alloc::format!(
            "thread={} timestamp_ns={} cpu={} target_cpu={}",
            __entry.thread,
            __entry.timestamp_ns,
            __entry.source_cpu,
            __entry.target_cpu
        )
    })
);

fn on_sched_wake(record: SchedWakeRecord) {
    if !__sched_wakeup.key_is_enabled() && !native_capture() {
        return;
    }
    let workers = [
        super::SCHED_TRACE_WORKER_ID.load(Ordering::Acquire),
        super::TRACE_PIPE_NOTIFY_WORKER_ID.load(Ordering::Acquire),
        super::TRACEPOINT_RECLAIM_WORKER_ID.load(Ordering::Acquire),
    ];
    if !should_defer_sched_switch(true, workers, 0, record.thread) {
        return;
    }
    let _guard = crate::sync::PreemptIrqSaveGuard::new();
    if publish_deferred(DeferredSchedSwitch::capture(DiagnosticRecord::Wake(record)))
        && !native_capture()
    {
        notify_sched_trace_worker();
    }
}

pub(super) fn publish_cpu(record: super::cpu::CpuSampleRecord) {
    // The timer producer already owns local IRQ exclusion.
    if publish_deferred(DeferredSchedSwitch::capture(DiagnosticRecord::Cpu(record)))
        && !native_capture()
    {
        notify_sched_trace_worker();
    }
}

pub(super) fn dropped() -> u64 {
    DEFERRED_DROPPED.load(Ordering::Acquire)
}

pub(super) fn pending() -> usize {
    DEFERRED_RINGS.get().map_or(0, |rings| {
        rings
            .iter()
            .map(|ring| {
                ring.head
                    .load(Ordering::Acquire)
                    .wrapping_sub(ring.tail.load(Ordering::Acquire))
            })
            .sum()
    })
}

/// Per-CPU publication and completed replay watermarks.
pub(super) fn positions() -> Vec<(usize, usize)> {
    DEFERRED_RINGS.get().map_or_else(Vec::new, |rings| {
        rings
            .iter()
            .map(|ring| {
                (
                    ring.head.load(Ordering::Acquire),
                    ring.replayed.load(Ordering::Acquire),
                )
            })
            .collect()
    })
}

pub(super) fn native_capture() -> bool {
    NATIVE_CAPTURE.load(Ordering::Acquire)
}

/// A descriptor owns the ring's single reader; the same reader also replays
/// any legacy consumers. IRQ producers never acquire this reader's mutex.
pub(super) struct NativeStream;

impl crate::pseudofs::DeviceOps for NativeStream {
    fn open(&self, _exclusive: bool) -> axfs_ng_vfs::VfsResult<()> {
        let current = crate::task::current_user_task();
        let thread = current.as_thread();
        if !thread.cred().has_cap_sys_admin()
            || !thread.proc_data.namespace_snapshot().in_initial_user_ns()
        {
            return Err(axfs_ng_vfs::VfsError::PermissionDenied);
        }
        let _guard = DRAIN_LOCK.lock();
        if NATIVE_CAPTURE.swap(true, Ordering::AcqRel) {
            return Err(axfs_ng_vfs::VfsError::ResourceBusy);
        }
        ax_runtime::diagnostics::publish_diagnostic_capture_gate(true);
        Ok(())
    }

    fn close(&self, _exclusive: bool) {
        let _guard = DRAIN_LOCK.lock();
        NATIVE_CAPTURE.store(false, Ordering::Release);
        ax_runtime::diagnostics::publish_diagnostic_capture_gate(false);
        if pending() != 0 {
            notify_sched_trace_worker();
        }
    }

    fn read_at(&self, buf: &mut [u8], _offset: u64) -> axfs_ng_vfs::VfsResult<usize> {
        if buf.len() < 160 {
            return Err(axfs_ng_vfs::VfsError::InvalidInput);
        }
        let _guard = DRAIN_LOCK.lock();
        if !native_capture() {
            return Err(axfs_ng_vfs::VfsError::BadState);
        }
        let Some(rings) = DEFERRED_RINGS.get() else {
            return Err(axfs_ng_vfs::VfsError::BadState);
        };
        if rings.is_empty() {
            return Ok(0);
        }
        let start = DRAIN_CPU_CURSOR.load(Ordering::Relaxed) % rings.len();
        let mut copied = 0;
        for offset in 0..rings.len() {
            let cpu = (start + offset) % rings.len();
            let ring = &rings[cpu];
            for _ in 0..64 {
                if buf.len() - copied < 160 {
                    break;
                }
                let Some(record) = ring.pop() else {
                    break;
                };
                let legacy = match record.record {
                    DiagnosticRecord::Switch(_) => __sched_switch.key_is_enabled(),
                    DiagnosticRecord::Wake(_) => __sched_wakeup.key_is_enabled(),
                    DiagnosticRecord::Cpu(_) => super::cpu::legacy_enabled(),
                };
                if legacy {
                    replay_sched_switch(record);
                }
                for (index, word) in wire(record).into_iter().enumerate() {
                    buf[copied + index * 8..copied + index * 8 + 8]
                        .copy_from_slice(&word.to_le_bytes());
                }
                copied += 160;
                ring.replayed.fetch_add(1, Ordering::Release);
            }
        }
        DRAIN_CPU_CURSOR.store((start + 1) % rings.len(), Ordering::Relaxed);
        Ok(copied)
    }

    fn write_at(&self, _buf: &[u8], _offset: u64) -> axfs_ng_vfs::VfsResult<usize> {
        Err(axfs_ng_vfs::VfsError::InvalidInput)
    }

    fn as_any(&self) -> &dyn core::any::Any {
        self
    }
}

fn wire(record: DeferredSchedSwitch) -> [u64; 20] {
    let mut words = [0; 20];
    match record.record {
        DiagnosticRecord::Switch(event) => {
            words[..8].copy_from_slice(&[
                2,
                event.timestamp_ns,
                record.pid_tgid,
                event.previous_thread,
                event.next_thread,
                u64::from(event.reason),
                u64::from(event.cpu.as_u32()),
                dropped(),
            ]);
        }
        DiagnosticRecord::Wake(event) => {
            words[..7].copy_from_slice(&[
                3,
                event.timestamp_ns,
                record.pid_tgid,
                event.thread,
                u64::from(event.source_cpu),
                u64::from(event.target_cpu),
                dropped(),
            ]);
        }
        DiagnosticRecord::Cpu(event) => {
            words[..8].copy_from_slice(&[
                4,
                event.timestamp_ns,
                event.pid_tgid,
                event.runtime_id,
                event.cpu,
                event.user,
                event.depth,
                event.stop,
            ]);
            words[12..20].copy_from_slice(&event.ips);
        }
    }
    words
}
