//! Time-related operations.

use core::sync::atomic::{AtomicBool, AtomicI64, Ordering};
pub use core::time::Duration;

/// A measurement of the system clock.
///
/// Currently, it reuses the [`core::time::Duration`] type. But it does not
/// represent a duration, but a clock time.
pub type TimeValue = Duration;

static WALL_TIME_ADJUSTMENT_NANOS: AtomicI64 = AtomicI64::new(0);
static RATE_ACTIVE: AtomicBool = AtomicBool::new(false);
static RATE: ax_sync::RawSpinLock<WallRate> = ax_sync::RawSpinLock::new(WallRate {
    start: 0,
    ppb: 0,
    slew: 0,
    phase: Phase::ZERO,
});

/// A phase correction is reported at discipline updates (once per second),
/// while realtime interpolates continuously between those updates. Keep its
/// original start across changes to frequency and independent adjtime slews.
#[derive(Clone, Copy)]
struct Phase {
    start: u64,
    offset: i64,
}

impl Phase {
    const ZERO: Self = Self {
        start: 0,
        offset: 0,
    };

    fn applied(self, now: u64) -> i64 {
        let budget = (now.saturating_sub(self.start) / 2000) as i64;
        self.offset.clamp(-budget, budget)
    }

    fn reported(self, now: u64) -> i64 {
        let elapsed = now.saturating_sub(self.start);
        self.offset - self.applied(self.start + (elapsed / NANOS_PER_SEC) * NANOS_PER_SEC)
    }
}

struct WallRate {
    start: u64,
    ppb: i64,
    slew: i64,
    phase: Phase,
}

impl WallRate {
    // Return elapsed correction and the unconsumed part of adjtime.
    // The phase adjustment runs at 500 ppm and stops exactly at its target.
    fn sample(&self, now: u64) -> (i64, i64) {
        let elapsed = now.saturating_sub(self.start);
        let budget = (elapsed / 2000) as i64;
        let applied = self.slew.clamp(-budget, budget);
        let drift = (elapsed as i128 * self.ppb as i128 / 1_000_000_000) as i64;
        // The base adjustment already includes corrections up to self.start.
        let phase = self.phase.applied(now) - self.phase.applied(self.start);
        (
            drift.saturating_add(applied).saturating_add(phase),
            self.slew - applied,
        )
    }
}

/// Number of milliseconds in a second.
pub const MILLIS_PER_SEC: u64 = 1_000;
/// Number of microseconds in a second.
pub const MICROS_PER_SEC: u64 = 1_000_000;
/// Number of nanoseconds in a second.
pub const NANOS_PER_SEC: u64 = 1_000_000_000;
/// Number of nanoseconds in a millisecond.
pub const NANOS_PER_MILLIS: u64 = 1_000_000;
/// Number of nanoseconds in a microsecond.
pub const NANOS_PER_MICROS: u64 = 1_000;

/// Platform assessment of the raw counter used by the scheduler clock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SchedulerClockStability {
    /// Every CPU observes one synchronized system counter.
    Stable,
    /// The raw counter is CPU-local and requires per-CPU correction.
    Unstable,
}

/// Failure to access the platform scheduler clock lifecycle.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SchedulerClockError {
    /// The logical CPU index is outside the installed per-CPU layout.
    #[error("logical CPU {cpu_id} is outside the installed per-CPU layout")]
    InvalidCpu { cpu_id: usize },
    /// The calling CPU has no validated CPU-local area yet.
    #[error("the calling CPU has no validated CPU-local area")]
    CurrentCpuUnavailable,
    /// An owner-only lifecycle operation was invoked from another CPU.
    #[error("scheduler clock CPU mismatch: expected {expected_cpu_id}, current {actual_cpu_id}")]
    WrongCurrentCpu {
        expected_cpu_id: usize,
        actual_cpu_id: usize,
    },
    /// The CPU scheduler clock is already online or being initialized.
    #[error("the scheduler clock CPU is already online")]
    CpuAlreadyOnline,
    /// The CPU scheduler clock is offline.
    #[error("the scheduler clock CPU is offline")]
    CpuOffline,
}

/// Failure to install a new wall-clock value.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum WallTimeError {
    /// The requested wall time precedes the current monotonic time.
    #[error("wall time cannot precede the current monotonic time")]
    BeforeMonotonic,
    /// The requested adjustment cannot be represented by the wall-clock state.
    #[error("wall-time adjustment is outside the supported range")]
    AdjustmentOutOfRange,
}

/// Time-related interfaces.
#[def_plat_interface]
pub trait TimeIf {
    /// Returns the current clock time in hardware ticks.
    fn current_ticks() -> u64;

    /// Converts hardware ticks to nanoseconds.
    fn ticks_to_nanos(ticks: u64) -> u64;

    /// Samples the raw scheduler clock directly in nanoseconds.
    ///
    /// The platform must read and convert one counter sample within this
    /// operation. Scheduler clock correction is applied by `ax-plat` after
    /// this raw sample crosses the platform boundary.
    fn scheduler_clock_raw_nanos() -> u64;

    /// Converts nanoseconds to hardware ticks.
    fn nanos_to_ticks(nanos: u64) -> u64;

    /// Reports whether the current architecture counter is synchronized
    /// across every runtime CPU.
    fn scheduler_clock_stability() -> SchedulerClockStability;

    /// Return epoch offset in nanoseconds (wall time offset to monotonic
    /// clock start).
    fn epochoffset_nanos() -> u64;

    /// Returns the IRQ number for the timer interrupt.
    fn irq_num() -> irq_framework::IrqId;

    /// Set a one-shot timer.
    ///
    /// A timer interrupt will be triggered at the specified monotonic time
    /// deadline (in nanoseconds). This capability is infallible: an already
    /// elapsed or sub-resolution deadline must be clamped to the device's
    /// minimum non-zero delta before the method returns. Implementations must
    /// not silently leave the previous event armed.
    fn set_oneshot_timer(deadline_ns: u64);

    /// Returns whether a claimed timer IRQ must physically quiesce the
    /// one-shot source before the interrupt controller completes the edge.
    ///
    /// Edge-triggered or rearm-cleared devices return `false`; level-triggered
    /// devices whose expired comparator remains observable return `true`.
    fn oneshot_timer_requires_irq_quiesce() -> bool;

    /// Returns a stopped one-shot timer to its active state and programs it.
    ///
    /// The implementation owns the architecture-specific activation order.
    /// Edge devices may need to unmask before programming a minimum delta;
    /// level devices may need to replace an expired comparator before unmask
    /// so controller EOI cannot latch the old level again.
    fn resume_oneshot_timer(deadline_ns: u64);

    /// Stops the current CPU's one-shot timer until it is programmed again.
    ///
    /// The interrupt source must become unobservable and its comparator must
    /// be discarded so a later resume cannot inherit a stale event.
    fn cancel_oneshot_timer();
}

/// Initializes the current CPU's scheduler-clock anchor before scheduler use.
///
/// # Errors
///
/// Returns an error if `cpu_id` does not identify the current installed CPU
/// area or if that CPU clock is already online.
///
/// # Safety
///
/// The current CPU must be offline, non-migrating and unable to take an
/// interrupt that can access scheduler-clock state.
pub unsafe fn init_scheduler_clock(cpu_id: usize) -> Result<(), SchedulerClockError> {
    let stability = scheduler_clock_stability();
    let raw_clock = scheduler_clock_raw_nanos();
    // SAFETY: forwarded from this function's offline-CPU contract.
    unsafe { crate::scheduler_clock::online_current_cpu(cpu_id, raw_clock, stability) }
}

/// Stops the current CPU's scheduler-clock publication.
///
/// # Errors
///
/// Returns an error if `cpu_id` is not current or its clock is already offline.
///
/// # Safety
///
/// The scheduler must have closed remote admission to this CPU and the caller
/// must exclude migration, local IRQs and scheduler-clock re-entry.
pub unsafe fn shutdown_scheduler_clock(cpu_id: usize) -> Result<(), SchedulerClockError> {
    // SAFETY: forwarded from this function's scheduler lifecycle contract.
    unsafe { crate::scheduler_clock::offline_current_cpu(cpu_id) }
}

/// Samples the current CPU's comparable wrapping scheduler clock in nanoseconds.
///
/// Stable platforms use the synchronized system counter. Unstable platforms
/// update the current CPU's corrected local publication.
///
/// # Errors
///
/// Returns an error when an unstable current CPU clock has no available
/// CPU-local state.
///
/// # Safety
///
/// The caller must own an initialized scheduler CPU and prevent migration for
/// the complete operation. Scheduler callers satisfy this through the owner
/// runqueue IRQ-save lock.
#[inline]
pub unsafe fn scheduler_clock_source() -> Result<u64, SchedulerClockError> {
    let raw_clock = scheduler_clock_raw_nanos();
    // SAFETY: forwarded from this function's migration-exclusion contract.
    unsafe { crate::scheduler_clock::source_current(raw_clock) }
}

/// Samples the current CPU's scheduler clock before an outer hard interrupt.
///
/// This is the only runtime boundary allowed to move a scheduler clock from
/// the stable fast path to corrected per-CPU clocks. The transition therefore
/// cannot split one hard-interrupt accounting interval across two clock
/// epochs.
///
/// # Errors
///
/// Returns an error if the current CPU clock has not been initialized.
///
/// # Safety
///
/// The caller must exclude migration and local IRQ re-entry, and must invoke
/// this function before starting the outer hard-interrupt time interval.
#[inline]
pub unsafe fn scheduler_clock_hardirq_sample() -> Result<u64, SchedulerClockError> {
    let stability = scheduler_clock_stability();
    let raw_clock = scheduler_clock_raw_nanos();
    // SAFETY: forwarded from this function's outer hard-IRQ entry contract.
    unsafe { crate::scheduler_clock::hardirq_sample(raw_clock, stability) }
}

/// Stamps the current CPU's scheduler clock from a local timer interrupt.
///
/// Clock stability transitions are deliberately excluded from this API. They
/// are committed before outer hard-interrupt accounting begins.
///
/// # Errors
///
/// Returns an error if the current CPU clock has not been initialized.
///
/// # Safety
///
/// The caller must exclude migration and local scheduler-clock re-entry. The
/// local timer interrupt path naturally satisfies both conditions.
#[inline]
pub unsafe fn scheduler_clock_tick() -> Result<u64, SchedulerClockError> {
    let raw_clock = scheduler_clock_raw_nanos();
    // SAFETY: forwarded from this function's local tick contract.
    unsafe { crate::scheduler_clock::tick(raw_clock) }
}

/// Returns nanoseconds elapsed since system boot.
pub fn monotonic_time_nanos() -> u64 {
    ticks_to_nanos(current_ticks())
}

/// Returns the time elapsed since system boot in [`TimeValue`].
pub fn monotonic_time() -> TimeValue {
    TimeValue::from_nanos(monotonic_time_nanos())
}

/// Returns nanoseconds elapsed since epoch (also known as realtime).
pub fn wall_time_nanos() -> u64 {
    if !RATE_ACTIVE.load(Ordering::Acquire) {
        return adjusted_wall_time_nanos(
            base_wall_time_nanos(),
            WALL_TIME_ADJUSTMENT_NANOS.load(Ordering::Acquire),
        );
    }
    let rate = RATE.lock_irqsave();
    let now = monotonic_time_nanos();
    let correction = rate.sample(now).0;
    adjusted_wall_time_nanos(
        now.saturating_add(epochoffset_nanos()),
        WALL_TIME_ADJUSTMENT_NANOS
            .load(Ordering::Relaxed)
            .saturating_add(correction),
    )
}

/// Returns the time elapsed since epoch (also known as realtime) in [`TimeValue`].
pub fn wall_time() -> TimeValue {
    TimeValue::from_nanos(wall_time_nanos())
}

/// Sets the system-wide wall clock without changing the monotonic clock.
///
/// The platform epoch remains the boot-time reference. This function stores a
/// signed adjustment relative to that reference so every wall-clock consumer
/// observes the same value while scheduler and relative-time accounting remain
/// tied to the monotonic counter.
///
/// # Errors
///
/// Returns [`WallTimeError::BeforeMonotonic`] if `new_time` is earlier than
/// the current monotonic time. Returns
/// [`WallTimeError::AdjustmentOutOfRange`] if either the timestamp or its
/// adjustment cannot be represented by the shared clock state.
pub fn set_wall_time(new_time: TimeValue) -> Result<(), WallTimeError> {
    let mut rate = RATE.lock_irqsave();
    let monotonic_nanos = monotonic_time_nanos();
    let requested_nanos =
        u64::try_from(new_time.as_nanos()).map_err(|_| WallTimeError::AdjustmentOutOfRange)?;
    // Match Linux do_settimeofday64 after its timespec validation:
    // wall_to_monotonic = monotonic - old_realtime, so rejecting
    // wall_to_monotonic > new_realtime - old_realtime rejects exactly
    // new_realtime < monotonic. clock_settime(2) documents this since Linux 4.3.
    if requested_nanos < monotonic_nanos {
        return Err(WallTimeError::BeforeMonotonic);
    }

    let base_nanos = monotonic_nanos.saturating_add(epochoffset_nanos());
    let adjustment = i128::from(requested_nanos) - i128::from(base_nanos);
    let adjustment = i64::try_from(adjustment).map_err(|_| WallTimeError::AdjustmentOutOfRange)?;
    rate.start = monotonic_nanos;
    rate.slew = 0;
    rate.phase = Phase::ZERO;
    WALL_TIME_ADJUSTMENT_NANOS.store(adjustment, Ordering::Release);
    RATE_ACTIVE.store(rate.ppb != 0, Ordering::Release);
    Ok(())
}

/// Set the realtime frequency (parts per billion), step the clock by
/// `step` nanoseconds and optionally replace its pending phase adjustment.
/// Returns the previous remaining adjustment in nanoseconds. The monotonic
/// clock and scheduler deadlines are independent of this state.
pub fn adjust_wall_time(ppb: i64, step: i64, slew: Option<i64>) -> Result<i64, WallTimeError> {
    update_wall_rate(ppb, step, slew, None)
}

/// Update the clock discipline without replacing an independent adjtime slew.
/// The optional signed phase is in nanoseconds.
pub fn adjust_wall_phase(ppb: i64, step: i64, phase: Option<i64>) -> Result<(), WallTimeError> {
    update_wall_rate(ppb, step, None, phase).map(|_| ())
}

/// Residual phase at the last clock discipline update, in nanoseconds.
pub fn pending_wall_phase() -> i64 {
    RATE.lock_irqsave().phase.reported(monotonic_time_nanos())
}

fn update_wall_rate(
    ppb: i64,
    step: i64,
    slew: Option<i64>,
    phase: Option<i64>,
) -> Result<i64, WallTimeError> {
    if ppb.unsigned_abs() > 101_000_000 {
        return Err(WallTimeError::AdjustmentOutOfRange);
    }
    let mut rate = RATE.lock_irqsave();
    let now = monotonic_time_nanos();
    let (elapsed, remaining) = rate.sample(now);
    let offset = WALL_TIME_ADJUSTMENT_NANOS
        .load(Ordering::Relaxed)
        .checked_add(elapsed)
        .and_then(|n| n.checked_add(step))
        .ok_or(WallTimeError::AdjustmentOutOfRange)?;
    if step != 0 && (epochoffset_nanos() as i128 + offset as i128) < 0 {
        return Err(WallTimeError::BeforeMonotonic);
    }
    *rate = WallRate {
        start: now,
        ppb,
        slew: slew.unwrap_or(remaining),
        phase: phase.map_or(rate.phase, |offset| Phase { start: now, offset }),
    };
    WALL_TIME_ADJUSTMENT_NANOS.store(offset, Ordering::Release);
    RATE_ACTIVE.store(
        rate.slew != 0 || ppb != 0 || rate.phase.applied(now) != rate.phase.offset,
        Ordering::Release,
    );
    Ok(remaining)
}

/// Remaining gradual wall-clock adjustment in nanoseconds.
pub fn pending_wall_adjustment() -> i64 {
    RATE.lock_irqsave().sample(monotonic_time_nanos()).1
}

fn base_wall_time_nanos() -> u64 {
    monotonic_time_nanos().saturating_add(epochoffset_nanos())
}

fn adjusted_wall_time_nanos(base_nanos: u64, adjustment_nanos: i64) -> u64 {
    if adjustment_nanos >= 0 {
        base_nanos.saturating_add(adjustment_nanos as u64)
    } else {
        base_nanos.saturating_sub(adjustment_nanos.unsigned_abs())
    }
}

/// Busy waiting for the given duration.
pub fn busy_wait(dur: Duration) {
    busy_wait_until(monotonic_time() + dur);
}

/// Busy waiting until reaching the given monotonic deadline.
pub fn busy_wait_until(deadline: TimeValue) {
    while monotonic_time() < deadline {
        core::hint::spin_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_adjustment_is_bounded_and_drift_continues_after_completion() {
        let rate = WallRate {
            start: 100,
            ppb: 1000,
            slew: -750_000,
            phase: Phase::ZERO,
        };
        assert_eq!(rate.sample(100), (0, -750_000));
        assert_eq!(rate.sample(1_000_000_100), (-499_000, -250_000));
        assert_eq!(rate.sample(2_000_000_100), (-748_000, 0));
    }

    #[test]
    fn phase_reports_at_update_boundaries_and_keeps_slew_independent() {
        for sign in [1, -1] {
            let phase = Phase {
                start: 100,
                offset: sign * 750_001,
            };
            assert_eq!(phase.reported(2100), phase.offset);
            assert_eq!(phase.reported(1_000_000_099), phase.offset);
            assert_eq!(phase.reported(1_000_000_100), sign * 250_001);
            assert_eq!(phase.reported(2_000_000_100), 0);
            // Rebase halfway through the first interval. Only subsequent
            // phase progress counts towards the new realtime base.
            let rate = WallRate {
                start: 500_000_100,
                ppb: 0,
                slew: 300_000,
                phase,
            };
            assert_eq!(rate.sample(rate.start), (0, 300_000));
            assert_eq!(
                rate.sample(1_000_000_100),
                (250_000 + sign * 250_000, 50_000)
            );
            assert_eq!(rate.sample(2_000_000_100), (300_000 + sign * 500_001, 0));
        }
    }

    #[test]
    fn wall_time_adjustment_moves_forward_and_backward() {
        assert_eq!(adjusted_wall_time_nanos(20, 5), 25);
        assert_eq!(adjusted_wall_time_nanos(20, -5), 15);
    }

    #[test]
    fn wall_time_adjustment_saturates_at_clock_bounds() {
        assert_eq!(adjusted_wall_time_nanos(u64::MAX - 1, 5), u64::MAX);
        assert_eq!(adjusted_wall_time_nanos(1, -5), 0);
    }
}
