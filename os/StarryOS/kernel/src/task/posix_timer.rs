//! POSIX per-process interval timers (timer_create, timer_settime, etc.)

use alloc::collections::BTreeMap;
#[cfg(axtest)]
use alloc::sync::Weak;
use core::{
    mem,
    ops::Bound::{Excluded, Included, Unbounded},
    sync::atomic::{AtomicBool, AtomicI32, Ordering},
    time::Duration,
};

use ax_runtime::hal::time::{NANOS_PER_SEC, monotonic_time_nanos, wall_time};
use linux_raw_sys::general::{
    CLOCK_BOOTTIME, CLOCK_MONOTONIC, CLOCK_MONOTONIC_COARSE, CLOCK_MONOTONIC_RAW,
    CLOCK_PROCESS_CPUTIME_ID, CLOCK_REALTIME, CLOCK_REALTIME_COARSE, CLOCK_THREAD_CPUTIME_ID,
    SIGEV_NONE, SIGEV_SIGNAL,
};
use starry_signal::{SignalInfo, Signo};

#[cfg(axtest)]
use super::PidIdentity;
use super::timer::{AlarmChange, AlarmSlot, AlarmTarget, AlarmToken};
use crate::{StarryError, StarryResult, sync::Mutex, time::ClockDeadline};

const EXPIRY_SCAN_BATCH_SIZE: usize = 16;
const MAX_TIMER_NANOS: u64 = i64::MAX as u64;

#[cfg(axtest)]
fn test_alarm_target() -> AlarmTarget {
    AlarmTarget::Process(Weak::<PidIdentity>::new())
}

#[derive(Clone, Copy)]
struct TimerClockSnapshot {
    realtime: u64,
    monotonic: u64,
    boottime: u64,
    cpu: u64,
}

impl TimerClockSnapshot {
    fn capture(mut now_ns: impl FnMut(u32) -> u64) -> Self {
        Self {
            realtime: now_ns(CLOCK_REALTIME),
            monotonic: now_ns(CLOCK_MONOTONIC),
            boottime: now_ns(CLOCK_BOOTTIME),
            cpu: 0,
        }
    }

    fn now(self, clock_id: u32) -> u64 {
        match clock_id {
            CLOCK_REALTIME => self.realtime,
            CLOCK_MONOTONIC => self.monotonic,
            CLOCK_BOOTTIME => self.boottime,
            CLOCK_PROCESS_CPUTIME_ID | CLOCK_THREAD_CPUTIME_ID => self.cpu,
            _ => unreachable!("unsupported POSIX timer clock"),
        }
    }
}

struct ExpiryOutcome {
    signal: Option<SignalInfo>,
    alarm_change: AlarmChange,
    uses_cpu: bool,
}

impl ExpiryOutcome {
    fn apply(self, target: AlarmTarget, emitter: &mut impl FnMut(SignalInfo)) {
        // settime/delete/exec invalidate the slot generation before updating
        // the alarm queue. Mirror Linux's it_signal_seq check at the signal
        // publication boundary so an expiry collected by an older generation
        // cannot publish after the timer was replaced.
        if self.alarm_change.is_current_generation()
            && let Some(signal) = self.signal
        {
            emitter(signal);
        }
        if !self.uses_cpu {
            self.alarm_change.apply(target);
        }
    }
}

struct ExpiryScanBatch {
    outcomes: heapless::Vec<ExpiryOutcome, EXPIRY_SCAN_BATCH_SIZE>,
    last_scanned_id: Option<i32>,
    complete: bool,
}

impl ExpiryScanBatch {
    const fn new() -> Self {
        Self {
            outcomes: heapless::Vec::new(),
            last_scanned_id: None,
            complete: false,
        }
    }

    fn push(&mut self, outcome: ExpiryOutcome) {
        if self.outcomes.push(outcome).is_err() {
            unreachable!("expiry scan produced more than one outcome per timer")
        }
    }

    fn apply(self, target: AlarmTarget, emitter: &mut impl FnMut(SignalInfo)) {
        for outcome in self.outcomes {
            outcome.apply(target.clone(), emitter);
        }
    }
}

/// Kernel-side representation of a POSIX timer.
struct PosixTimer {
    /// Stable creating thread for CLOCK_THREAD_CPUTIME_ID.
    thread: Option<super::WeakUserTaskRef>,
    /// Overrun count from the most recently delivered notification.
    overrun: i32,
    /// The clock used by this timer.
    clock_id: u32,
    /// Signal to deliver on expiry (None for SIGEV_NONE).
    signo: Option<Signo>,
    /// The sigev_value passed by the user at timer_create time.
    /// Delivered back in siginfo_t.si_value on expiry.
    sigev_value: i64,
    /// Interval for periodic timers (0 = one-shot).
    interval_ns: u64,
    /// Relative realtime timers run on the monotonic clock.
    deadline_clock_id: u32,
    /// Absolute deadline in `deadline_clock_id`'s domain, or 0 if disarmed.
    deadline_ns: u64,
    /// Stable alarm-queue identity with generation-based stale-wakeup rejection.
    alarm_slot: AlarmSlot,
}

impl PosixTimer {
    fn uses_cpu(&self) -> bool {
        matches!(
            self.clock_id,
            CLOCK_PROCESS_CPUTIME_ID | CLOCK_THREAD_CPUTIME_ID
        )
    }

    fn alarm_deadline(&self) -> Option<ClockDeadline> {
        // CPU timers are driven exclusively by scheduler accounting.
        if self.uses_cpu() {
            return None;
        }
        let deadline = Duration::from_nanos(self.deadline_ns);
        if self.deadline_clock_id == CLOCK_REALTIME {
            Some(ClockDeadline::Realtime(deadline))
        } else {
            Some(ClockDeadline::Monotonic(deadline))
        }
    }

    fn poll_expiry(&mut self, now: u64, trigger: Option<&AlarmToken>) -> Option<ExpiryOutcome> {
        if self.deadline_ns == 0 {
            return None;
        }
        if trigger.is_some_and(|token| !self.alarm_slot.matches(token)) {
            return None;
        }

        if now >= self.deadline_ns {
            let elapsed = now.saturating_sub(self.deadline_ns);
            let overrun = elapsed
                .checked_div(self.interval_ns)
                .unwrap_or(0)
                .min(i32::MAX as u64) as i32;
            let signal = self
                .signo
                .map(|signo| SignalInfo::new_timer(signo, self.sigev_value, overrun));
            let alarm_change = if let Some(elapsed_periods) = elapsed.checked_div(self.interval_ns)
            {
                // Advance to the first future period. A delayed worker
                // produces one coalesced signal rather than an unbounded
                // burst of immediate re-firings.
                let periods = elapsed_periods.saturating_add(1);
                self.deadline_ns = self
                    .deadline_ns
                    .saturating_add(periods.saturating_mul(self.interval_ns))
                    .min(MAX_TIMER_NANOS);
                self.alarm_slot.replace(self.alarm_deadline())
            } else {
                self.deadline_ns = 0;
                self.alarm_slot.replace(None)
            };
            return Some(ExpiryOutcome {
                signal,
                alarm_change,
                uses_cpu: self.uses_cpu(),
            });
        }

        trigger.map(|_| {
            // The physical alarm may precede a non-monotonic clock deadline.
            // Its queue entry was consumed, so publish the remaining interval
            // again.
            ExpiryOutcome {
                signal: None,
                uses_cpu: false,
                alarm_change: self.alarm_slot.replace(self.alarm_deadline()),
            }
        })
    }
}

/// The value/interval pair passed to `timer_settime`.
pub struct TimerSpec {
    pub value_sec: i64,
    pub value_nsec: i64,
    pub interval_sec: i64,
    pub interval_nsec: i64,
}

/// Per-process POSIX timer table.
pub struct PosixTimerTable {
    next_id: AtomicI32,
    armed: AtomicBool,
    cpu_armed: AtomicBool,
    has_thread_clocks: AtomicBool,
    timers: Mutex<BTreeMap<i32, PosixTimer>>,
}

impl Default for PosixTimerTable {
    fn default() -> Self {
        Self {
            next_id: AtomicI32::new(0),
            armed: AtomicBool::new(false),
            cpu_armed: AtomicBool::new(false),
            has_thread_clocks: AtomicBool::new(false),
            timers: Mutex::new(BTreeMap::new()),
        }
    }
}

/// Returns true if the clock is valid for use with POSIX timers (timer_create).
/// Linux returns EOPNOTSUPP for RAW/COARSE clocks.
fn is_supported_timer_clock(clock_id: u32) -> bool {
    matches!(
        clock_id,
        CLOCK_REALTIME
            | CLOCK_MONOTONIC
            | CLOCK_BOOTTIME
            | CLOCK_PROCESS_CPUTIME_ID
            | CLOCK_THREAD_CPUTIME_ID
    )
}

/// Returns true if the clock is known by the system at all.
fn is_valid_clock(clock_id: u32) -> bool {
    matches!(
        clock_id,
        CLOCK_REALTIME
            | CLOCK_REALTIME_COARSE
            | CLOCK_MONOTONIC
            | CLOCK_MONOTONIC_RAW
            | CLOCK_MONOTONIC_COARSE
            | CLOCK_BOOTTIME
            | CLOCK_PROCESS_CPUTIME_ID
            | CLOCK_THREAD_CPUTIME_ID
    )
}

fn clock_now_ns(clock_id: u32) -> u64 {
    match clock_id {
        CLOCK_REALTIME | CLOCK_REALTIME_COARSE => {
            let t = wall_time();
            t.as_secs()
                .saturating_mul(NANOS_PER_SEC)
                .saturating_add(t.subsec_nanos() as u64)
        }
        _ => monotonic_time_nanos() as u64,
    }
}

fn cpu_nanos((user, system): (Duration, Duration)) -> u64 {
    user.saturating_add(system)
        .as_nanos()
        .min(MAX_TIMER_NANOS as u128) as u64
}

fn timespec_to_nanos_saturated(seconds: i64, nanoseconds: i64) -> u64 {
    (seconds as u64)
        .saturating_mul(NANOS_PER_SEC)
        .saturating_add(nanoseconds as u64)
        .min(MAX_TIMER_NANOS)
}

impl PosixTimerTable {
    fn publish_armed_state(&self, timers: &BTreeMap<i32, PosixTimer>) {
        self.cpu_armed.store(
            timers
                .values()
                .any(|timer| timer.deadline_ns != 0 && timer.uses_cpu()),
            Ordering::Release,
        );
        self.armed.store(
            timers
                .values()
                .any(|timer| timer.deadline_ns != 0 && !timer.uses_cpu()),
            Ordering::Release,
        );
    }

    pub(crate) fn has_cpu_timers(&self) -> bool {
        self.cpu_armed.load(Ordering::Acquire)
    }

    /// The timer worker may run repeatedly between queueing and
    /// delivery. timer_getoverrun must agree with the delivered siginfo.
    pub(crate) fn delivered(&self, signal: &SignalInfo) {
        if let Some(id) = signal.timer_id()
            && let Some(timer) = self.timers.lock().get_mut(&id)
            && timer.signo == Some(signal.signo())
        {
            timer.overrun = signal.timer_overrun() as i32;
        }
    }

    pub(crate) fn overrun(&self, id: i32) -> Option<i32> {
        self.timers.lock().get(&id).map(|timer| timer.overrun)
    }

    /// Returns whether a system clock expiry scan can observe an armed timer.
    pub fn has_armed_timers(&self) -> bool {
        self.armed.load(Ordering::Acquire)
    }

    /// Create a new POSIX timer. Returns the timer ID.
    pub fn create(
        &self,
        clock_id: u32,
        sigev_notify: u32,
        sigev_signo: i32,
        sigev_value: i64,
    ) -> StarryResult<i32> {
        if !is_supported_timer_clock(clock_id) {
            if is_valid_clock(clock_id) {
                return Err(StarryError::OperationNotSupported);
            } else {
                return Err(StarryError::InvalidInput);
            }
        }

        let signo = match sigev_notify {
            SIGEV_NONE => None,
            SIGEV_SIGNAL => {
                if sigev_signo <= 0 || sigev_signo > 64 {
                    return Err(StarryError::InvalidInput);
                }
                Signo::from_repr(sigev_signo as u8)
            }
            _ => return Err(StarryError::InvalidInput),
        };

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let timer = PosixTimer {
            thread: (clock_id == CLOCK_THREAD_CPUTIME_ID)
                .then(|| super::current_user_task().downgrade()),
            overrun: 0,
            clock_id,
            signo,
            sigev_value,
            interval_ns: 0,
            deadline_clock_id: clock_id,
            deadline_ns: 0,
            alarm_slot: AlarmSlot::new(),
        };
        let mut timers = self.timers.lock();
        if timer.thread.is_some() {
            self.has_thread_clocks.store(true, Ordering::Release);
        }
        timers.insert(id, timer);
        Ok(id)
    }

    /// Delete a timer. Returns true if it existed.
    pub fn delete(&self, id: i32) -> bool {
        let timer = {
            let mut timers = self.timers.lock();
            let timer = timers.remove(&id);
            self.publish_armed_state(&timers);
            timer
        };
        if let Some(timer) = timer {
            let cancellation = timer.alarm_slot.replace(None);
            cancellation.apply_cancellation();
            true
        } else {
            false
        }
    }

    /// Clear all timers. Used on execve.
    pub fn clear(&self) {
        let timers = {
            let mut timers = self.timers.lock();
            let removed = mem::take(&mut *timers);
            self.armed.store(false, Ordering::Release);
            self.cpu_armed.store(false, Ordering::Release);
            self.has_thread_clocks.store(false, Ordering::Release);
            removed
        };
        for timer in timers.into_values() {
            let cancellation = timer.alarm_slot.replace(None);
            cancellation.apply_cancellation();
        }
    }

    /// An exited thread cannot accumulate more CPU time. Invalidate pending
    /// expirations without deleting IDs owned by the surviving thread group.
    pub(super) fn retire_thread(&self, owner: super::WeakUserTaskRef) -> bool {
        if !self.has_thread_clocks.load(Ordering::Acquire) {
            return false;
        }
        let mut timers = self.timers.lock();
        let mut changed = false;
        for timer in timers
            .values_mut()
            .filter(|timer| timer.thread == Some(owner))
        {
            timer.thread = None;
            timer.deadline_ns = 0;
            let _ = timer.alarm_slot.replace(None);
            changed = true;
        }
        self.has_thread_clocks.store(
            timers.values().any(|timer| timer.thread.is_some()),
            Ordering::Release,
        );
        self.publish_armed_state(&timers);
        changed
    }

    // Read the clock owner under the table lock, then sample
    // scheduler state without the lock. Timer IDs are never reused on delete.
    fn sample(&self, id: i32) -> Result<TimerClockSnapshot, ()> {
        let (clock, owner) = {
            let timers = self.timers.lock();
            let timer = timers.get(&id).ok_or(())?;
            (timer.clock_id, timer.thread)
        };
        let mut clocks = TimerClockSnapshot::capture(clock_now_ns);
        clocks.cpu = match clock {
            CLOCK_PROCESS_CPUTIME_ID => {
                cpu_nanos(super::current_user_task().as_thread().proc_data.cpu_time())
            }
            CLOCK_THREAD_CPUTIME_ID => {
                let task = owner.ok_or(())?.upgrade().map_err(|_| ())?.ok_or(())?;
                cpu_nanos(task.as_thread().cpu_time_output())
            }
            _ => 0,
        };
        Ok(clocks)
    }

    /// Set (arm/disarm) a timer. Returns the old (interval, remaining) in nanos.
    pub fn settime(
        &self,
        target: AlarmTarget,
        id: i32,
        flags: i32,
        offsets: crate::namespace::TimeOffsets,
        spec: TimerSpec,
    ) -> Result<(u64, u64), ()> {
        let TimerSpec {
            value_sec,
            value_nsec,
            interval_sec,
            interval_nsec,
        } = spec;
        // Validate timespec values
        if value_nsec < 0 || value_nsec >= NANOS_PER_SEC as i64 {
            return Err(());
        }
        if interval_nsec < 0 || interval_nsec >= NANOS_PER_SEC as i64 {
            return Err(());
        }
        if value_sec < 0 {
            return Err(());
        }
        if interval_sec < 0 {
            return Err(());
        }
        let clocks = self.sample(id)?;

        let (old, alarm_change) = {
            let mut timers = self.timers.lock();
            let timer = timers.get_mut(&id).ok_or(())?;
            if timer.clock_id == CLOCK_THREAD_CPUTIME_ID && timer.thread.is_none() {
                return Err(());
            }

            // Compute old remaining time
            let old_interval = timer.interval_ns;
            let old_remaining = if timer.deadline_ns > 0 {
                let now = clocks.now(timer.deadline_clock_id);
                timer.deadline_ns.saturating_sub(now)
            } else {
                0
            };

            // Compute new values
            let new_value_ns = timespec_to_nanos_saturated(value_sec, value_nsec);
            let new_interval_ns = timespec_to_nanos_saturated(interval_sec, interval_nsec);

            timer.interval_ns = new_interval_ns;
            timer.overrun = 0;

            let deadline = if new_value_ns == 0 {
                timer.deadline_ns = 0;
                None
            } else {
                let absolute = flags & 1 != 0; // TIMER_ABSTIME
                timer.deadline_clock_id = if absolute || timer.uses_cpu() {
                    timer.clock_id
                } else {
                    CLOCK_MONOTONIC
                };
                timer.deadline_ns = if absolute {
                    // Zero is reserved for disarm. An absolute deadline before
                    // host boot must instead cause an immediate expiration.
                    offsets
                        .deadline(timer.clock_id, Duration::from_nanos(new_value_ns))
                        .as_nanos()
                        .clamp(1, MAX_TIMER_NANOS as u128) as u64
                } else {
                    clocks
                        .now(timer.deadline_clock_id)
                        .saturating_add(new_value_ns)
                        .min(MAX_TIMER_NANOS)
                };
                timer.alarm_deadline()
            };

            let change = timer.alarm_slot.replace(deadline);
            let alarm_change = (!timer.uses_cpu()).then_some(change);
            self.publish_armed_state(&timers);
            ((old_interval, old_remaining), alarm_change)
        };

        // The alarm queue is a sleeping task-context boundary. Never enter it
        // while the per-process timer metadata is locked.
        if let Some(change) = alarm_change {
            change.apply(target);
        }

        Ok(old)
    }

    /// Get the current timer state. Returns (interval_ns, remaining_ns).
    pub fn gettime(&self, id: i32) -> Result<(u64, u64), ()> {
        let clocks = self.sample(id)?;
        let timers = self.timers.lock();
        let timer = timers.get(&id).ok_or(())?;

        let remaining = if timer.deadline_ns > 0 {
            let now = clocks.now(timer.deadline_clock_id);
            timer.deadline_ns.saturating_sub(now)
        } else {
            0
        };

        Ok((timer.interval_ns, remaining))
    }

    pub(crate) fn poll_expired_for(
        &self,
        target: AlarmTarget,
        token: &AlarmToken,
        mut emitter: impl FnMut(SignalInfo),
    ) {
        if !self.has_armed_timers() {
            return;
        }
        self.poll_expired_at(target, Some(token), clock_now_ns, &mut emitter);
    }

    fn poll_expired_at(
        &self,
        target: AlarmTarget,
        trigger: Option<&AlarmToken>,
        now_ns: impl FnMut(u32) -> u64,
        mut emitter: impl FnMut(SignalInfo),
    ) {
        let clocks = TimerClockSnapshot::capture(now_ns);
        self.poll_matching(
            target,
            trigger,
            |timer| (!timer.uses_cpu()).then(|| clocks.now(timer.deadline_clock_id)),
            &mut emitter,
        );
    }

    pub(crate) fn poll_cpu(
        &self,
        target: AlarmTarget,
        owner: super::WeakUserTaskRef,
        process: (Duration, Duration),
        thread: (Duration, Duration),
        mut emitter: impl FnMut(SignalInfo),
    ) {
        let process = cpu_nanos(process);
        let thread = cpu_nanos(thread);
        self.poll_matching(
            target,
            None,
            |timer| match timer.clock_id {
                CLOCK_PROCESS_CPUTIME_ID => Some(process),
                CLOCK_THREAD_CPUTIME_ID if timer.thread == Some(owner) => Some(thread),
                _ => None,
            },
            &mut emitter,
        );
    }

    fn poll_matching(
        &self,
        target: AlarmTarget,
        trigger: Option<&AlarmToken>,
        sample: impl Fn(&PosixTimer) -> Option<u64>,
        emitter: &mut impl FnMut(SignalInfo),
    ) {
        let upper_id = {
            let timers = self.timers.lock();
            timers.last_key_value().map(|(&id, _)| id)
        };
        let Some(upper_id) = upper_id else {
            return;
        };

        let mut cursor = None;
        loop {
            let batch = self.collect_expiry_batch(cursor, upper_id, trigger, &sample);
            let complete = batch.complete;
            let next_cursor = batch.last_scanned_id;
            batch.apply(target.clone(), emitter);
            if complete {
                break;
            }
            let Some(next_cursor) = next_cursor else {
                break;
            };
            cursor = Some(next_cursor);
        }
    }

    fn collect_expiry_batch(
        &self,
        start_after: Option<i32>,
        upper_id: i32,
        trigger: Option<&AlarmToken>,
        sample: impl Fn(&PosixTimer) -> Option<u64>,
    ) -> ExpiryScanBatch {
        let mut batch = ExpiryScanBatch::new();
        let mut timers = self.timers.lock();
        {
            let lower_bound = start_after.map_or(Unbounded, Excluded);
            let mut candidates = timers.range_mut((lower_bound, Included(upper_id)));
            for _ in 0..EXPIRY_SCAN_BATCH_SIZE {
                let Some((&id, timer)) = candidates.next() else {
                    break;
                };
                batch.last_scanned_id = Some(id);
                if let Some(now) = sample(timer)
                    && let Some(mut outcome) = timer.poll_expiry(now, trigger)
                {
                    if let Some(info) = &mut outcome.signal {
                        info.set_timer_id(id);
                    }
                    batch.push(outcome);
                }
            }
            batch.complete = candidates.next().is_none();
        }
        self.publish_armed_state(&timers);
        batch
    }
}

#[cfg(all(test, not(axtest)))]
fn posix_timer_clock_validation_rules_hold_for_test() -> bool {
    use linux_raw_sys::general::{
        CLOCK_BOOTTIME, CLOCK_MONOTONIC, CLOCK_MONOTONIC_COARSE, CLOCK_MONOTONIC_RAW,
        CLOCK_PROCESS_CPUTIME_ID, CLOCK_REALTIME, CLOCK_REALTIME_COARSE, CLOCK_THREAD_CPUTIME_ID,
    };

    let supported = is_supported_timer_clock(CLOCK_REALTIME)
        && is_supported_timer_clock(CLOCK_MONOTONIC)
        && is_supported_timer_clock(CLOCK_BOOTTIME)
        && is_supported_timer_clock(CLOCK_PROCESS_CPUTIME_ID)
        && is_supported_timer_clock(CLOCK_THREAD_CPUTIME_ID);
    let unsupported_raw = !is_supported_timer_clock(CLOCK_MONOTONIC_RAW);
    let unsupported_coarse = !is_supported_timer_clock(CLOCK_MONOTONIC_COARSE);
    let unsupported_coarse_rt = !is_supported_timer_clock(CLOCK_REALTIME_COARSE);
    let unknown = !is_supported_timer_clock(999);

    // is_valid_clock: broader set includes RAW/COARSE/CPU-time clocks.
    let valid_known = is_valid_clock(CLOCK_REALTIME)
        && is_valid_clock(CLOCK_REALTIME_COARSE)
        && is_valid_clock(CLOCK_MONOTONIC)
        && is_valid_clock(CLOCK_MONOTONIC_RAW)
        && is_valid_clock(CLOCK_MONOTONIC_COARSE)
        && is_valid_clock(CLOCK_BOOTTIME)
        && is_valid_clock(CLOCK_PROCESS_CPUTIME_ID)
        && is_valid_clock(CLOCK_THREAD_CPUTIME_ID);
    let invalid_unknown = !is_valid_clock(999);

    supported
        && unsupported_raw
        && unsupported_coarse
        && unsupported_coarse_rt
        && unknown
        && valid_known
        && invalid_unknown
}

#[cfg(axtest)]
fn posix_timer_active_gate_rules_hold_for_test() -> bool {
    let timers = PosixTimerTable::default();
    let Ok(id) = timers.create(CLOCK_MONOTONIC, SIGEV_NONE, 0, 0) else {
        return false;
    };
    if timers.has_armed_timers() {
        return false;
    }

    let armed = timers.settime(
        test_alarm_target(),
        id,
        0,
        Default::default(),
        TimerSpec {
            value_sec: 0,
            value_nsec: 1_000_000,
            interval_sec: 0,
            interval_nsec: 0,
        },
    );
    if armed.is_err() || !timers.has_armed_timers() {
        return false;
    }

    let disarmed = timers.settime(
        test_alarm_target(),
        id,
        0,
        Default::default(),
        TimerSpec {
            value_sec: 0,
            value_nsec: 0,
            interval_sec: 0,
            interval_nsec: 0,
        },
    );
    disarmed.is_ok() && !timers.has_armed_timers() && timers.delete(id)
}

#[cfg(axtest)]
fn posix_timer_clock_sampling_rules_hold_for_test() -> bool {
    use core::cell::Cell;

    let table = PosixTimerTable::default();
    {
        let mut timers = table.timers.lock();
        timers.insert(
            1,
            PosixTimer {
                overrun: 0,
                thread: None,
                clock_id: CLOCK_MONOTONIC,
                deadline_clock_id: CLOCK_MONOTONIC,
                signo: None,
                sigev_value: 0,
                interval_ns: 0,
                deadline_ns: 1,
                alarm_slot: AlarmSlot::new(),
            },
        );
        table.publish_armed_state(&timers);
    }

    let sampled_outside_metadata = Cell::new(false);
    table.poll_expired_at(
        test_alarm_target(),
        None,
        |_| {
            sampled_outside_metadata.set(table.timers.try_lock().is_some());
            2
        },
        |_| {},
    );
    sampled_outside_metadata.get()
}

#[cfg(axtest)]
fn posix_timer_saturating_timespec_rules_hold_for_test() -> bool {
    let table = PosixTimerTable::default();
    let Ok(id) = table.create(CLOCK_MONOTONIC, SIGEV_NONE, 0, 0) else {
        return false;
    };
    if table
        .settime(
            test_alarm_target(),
            id,
            1,
            Default::default(),
            TimerSpec {
                value_sec: i64::MAX,
                value_nsec: (NANOS_PER_SEC - 1) as i64,
                interval_sec: i64::MAX,
                interval_nsec: (NANOS_PER_SEC - 1) as i64,
            },
        )
        .is_err()
    {
        return false;
    }

    let timers = table.timers.lock();
    let Some(timer) = timers.get(&id) else {
        return false;
    };
    timer.deadline_ns == i64::MAX as u64 && timer.interval_ns == i64::MAX as u64
}

#[cfg(axtest)]
fn posix_timer_expiry_batch_rules_hold_for_test() -> bool {
    use core::cell::Cell;

    let table = PosixTimerTable::default();
    {
        let mut timers = table.timers.lock();
        for id in 0..=(EXPIRY_SCAN_BATCH_SIZE as i32) {
            timers.insert(
                id,
                PosixTimer {
                    overrun: 0,
                    thread: None,
                    clock_id: CLOCK_MONOTONIC,
                    deadline_clock_id: CLOCK_MONOTONIC,
                    signo: Some(Signo::SIGALRM),
                    sigev_value: id as i64,
                    interval_ns: 0,
                    deadline_ns: 1,
                    alarm_slot: AlarmSlot::new(),
                },
            );
        }
        table.publish_armed_state(&timers);
    }

    let emitted = Cell::new(0);
    let callbacks_outside_metadata = Cell::new(true);
    table.poll_expired_at(
        test_alarm_target(),
        None,
        |_| 2,
        |_| {
            callbacks_outside_metadata
                .set(callbacks_outside_metadata.get() && table.timers.try_lock().is_some());
            emitted.set(emitted.get() + 1);
        },
    );
    emitted.get() == EXPIRY_SCAN_BATCH_SIZE + 1
        && callbacks_outside_metadata.get()
        && !table.has_armed_timers()
}

#[cfg(axtest)]
fn posix_timer_stale_expiry_signal_is_suppressed_for_test() -> bool {
    use core::cell::Cell;

    let table = PosixTimerTable::default();
    {
        let mut timers = table.timers.lock();
        timers.insert(
            1,
            PosixTimer {
                overrun: 0,
                thread: None,
                clock_id: CLOCK_MONOTONIC,
                deadline_clock_id: CLOCK_MONOTONIC,
                signo: Some(Signo::SIGALRM),
                sigev_value: 7,
                interval_ns: 0,
                deadline_ns: 1,
                alarm_slot: AlarmSlot::new(),
            },
        );
        table.publish_armed_state(&timers);
    }

    let batch = table.collect_expiry_batch(None, 1, None, |_| Some(2));
    if batch.outcomes.len() != 1 {
        return false;
    }
    if table
        .settime(
            test_alarm_target(),
            1,
            0,
            Default::default(),
            TimerSpec {
                value_sec: 0,
                value_nsec: 0,
                interval_sec: 0,
                interval_nsec: 0,
            },
        )
        .is_err()
    {
        return false;
    }

    let emitted = Cell::new(0);
    batch.apply(test_alarm_target(), &mut |_| emitted.set(emitted.get() + 1));
    emitted.get() == 0
}

#[cfg(all(test, not(axtest)))]
mod tests {
    use super::{
        EXPIRY_SCAN_BATCH_SIZE, ExpiryOutcome, ExpiryScanBatch,
        posix_timer_clock_validation_rules_hold_for_test,
    };

    #[test]
    fn posix_timer_clock_validation_rules_hold() {
        assert!(posix_timer_clock_validation_rules_hold_for_test());
    }

    #[test]
    fn cpu_expiry_coalesces_periods_without_a_wall_alarm() {
        use super::*;
        let mut timer = PosixTimer {
            clock_id: CLOCK_PROCESS_CPUTIME_ID,
            deadline_clock_id: CLOCK_PROCESS_CPUTIME_ID,
            thread: None,
            overrun: 0,
            signo: Some(Signo::SIGALRM),
            sigev_value: 0,
            interval_ns: 5,
            deadline_ns: 10,
            alarm_slot: AlarmSlot::new(),
        };
        assert!(timer.poll_expiry(9, None).is_none());
        let outcome = timer.poll_expiry(26, None).unwrap();
        assert_eq!(timer.deadline_ns, 30);
        assert_eq!(timer.overrun, 0);
        assert_eq!(outcome.signal.unwrap().timer_overrun(), 3);
        assert!(timer.alarm_deadline().is_none());
        timer.interval_ns = 1;
        let outcome = timer.poll_expiry(MAX_TIMER_NANOS - 1, None).unwrap();
        assert_eq!(outcome.signal.unwrap().timer_overrun(), i32::MAX as u32);
        assert_eq!(timer.overrun, 0);
    }

    #[test]
    fn expiry_scan_uses_a_fixed_capacity_batch() {
        let batch = ExpiryScanBatch::new();
        let _: &heapless::Vec<ExpiryOutcome, { EXPIRY_SCAN_BATCH_SIZE }> = &batch.outcomes;
    }
}

#[cfg(all(test, axtest))]
mod axtests {
    #[axtest::axtest]
    fn posix_timer_active_gate_rules_hold() {
        assert!(super::posix_timer_active_gate_rules_hold_for_test());
    }

    #[axtest::axtest]
    fn posix_timer_clock_sampling_rules_hold() {
        assert!(super::posix_timer_clock_sampling_rules_hold_for_test());
    }

    #[axtest::axtest]
    fn posix_timer_saturating_timespec_rules_hold() {
        assert!(super::posix_timer_saturating_timespec_rules_hold_for_test());
    }

    #[axtest::axtest]
    fn posix_timer_expiry_batch_rules_hold() {
        assert!(super::posix_timer_expiry_batch_rules_hold_for_test());
    }

    #[axtest::axtest]
    fn posix_timer_stale_expiry_signal_is_suppressed() {
        assert!(super::posix_timer_stale_expiry_signal_is_suppressed_for_test());
    }
}
