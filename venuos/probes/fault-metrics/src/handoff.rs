//! Measures one selected PI mutex during a fault metrics window.
use core::sync::atomic::{AtomicU64, Ordering};

use ax_sync::RawSpinLock;

use super::{ACTIVE, CLOCK, Stage, Timer};

static BIND: RawSpinLock<()> = RawSpinLock::new(());
static DEVICE: AtomicU64 = AtomicU64::new(0);
static INODE: AtomicU64 = AtomicU64::new(0);
static LOCK: AtomicU64 = AtomicU64::new(0);
// The target mutex's own wait lock orders publication and claim.
static RELEASE_NS: AtomicU64 = AtomicU64::new(0);

pub(super) fn reset(device: u64, inode: u64) {
    let _guard = BIND.lock_irqsave();
    DEVICE.store(device, Ordering::Relaxed);
    INODE.store(inode, Ordering::Relaxed);
    LOCK.store(0, Ordering::Release);
    RELEASE_NS.store(0, Ordering::Relaxed);
}

/// Binds the requested inode to its unique PI mutex lifetime.
pub fn bind(device: u64, inode: u64, lock: u64) {
    if lock == 0 || LOCK.load(Ordering::Acquire) != 0 {
        return;
    }
    let generation = ACTIVE.load(Ordering::Acquire);
    if generation == 0 || inode != INODE.load(Ordering::Relaxed) || inode == 0 {
        return;
    }
    let _guard = BIND.lock_irqsave();
    if ACTIVE.load(Ordering::Acquire) == generation
        && inode == INODE.load(Ordering::Relaxed)
        && device == DEVICE.load(Ordering::Relaxed)
        && LOCK.load(Ordering::Relaxed) == 0
    {
        LOCK.store(lock, Ordering::Release);
    }
}

pub(super) fn target() -> (u64, u64, bool) {
    (
        DEVICE.load(Ordering::Relaxed),
        INODE.load(Ordering::Relaxed),
        LOCK.load(Ordering::Relaxed) != 0,
    )
}

/// Starts a targeted slow acquisition before waiter registration.
pub fn begin(lock: u64) -> Option<Timer> {
    (LOCK.load(Ordering::Acquire) == lock)
        .then(Timer::start)
        .flatten()
}

/// Records the ownerless publication under the same mutex's wait lock.
pub fn ownerless(lock: u64) {
    if LOCK.load(Ordering::Acquire) != lock {
        return;
    }
    // The target may change between windows. Serialize the stamp with reset;
    // the binding lock never acquires a PI wait lock.
    let _guard = BIND.lock_irqsave();
    if LOCK.load(Ordering::Relaxed) == lock
        && ACTIVE.load(Ordering::Acquire) != 0
        && let Some(clock) = CLOCK.get()
    {
        RELEASE_NS.store(clock(), Ordering::Relaxed);
    }
}

/// Captures the last ownerless publication and successful claim under the wait lock.
pub fn claim(lock: u64) -> Option<(u64, u64)> {
    if LOCK.load(Ordering::Acquire) != lock || ACTIVE.load(Ordering::Acquire) == 0 {
        return None;
    }
    Some((RELEASE_NS.load(Ordering::Relaxed), CLOCK.get()?()))
}

/// Aggregates a completed slow acquisition from the acquiring task.
pub fn finish(timer: Timer, lock: u64, claim: Option<(u64, u64)>) {
    let end = (timer.clock)();
    timer.record(lock, end, |shard| {
        let elapsed = end.saturating_sub(timer.start_ns);
        if let Some((release, claim)) = claim
            && timer.start_ns <= release
            && release <= claim
            && claim <= end
        {
            for (stage, ns) in [
                (Stage::PiSlowPaired, elapsed),
                (Stage::PiBeforeHandoff, release - timer.start_ns),
                (Stage::PiHandoffToClaim, claim - release),
                (Stage::PiClaimToReturn, end - claim),
            ] {
                shard.stages[stage as usize].record(ns);
            }
        } else {
            shard.stages[Stage::PiSlowUnpaired as usize].record(elapsed);
        }
    });
}
