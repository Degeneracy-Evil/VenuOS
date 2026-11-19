//! Measures one selected PI mutex during a fault metrics window.
use core::{
    num::{NonZeroU32, NonZeroU64},
    sync::atomic::{AtomicU64, Ordering},
};

use ax_sync::RawSpinLock;

use super::{ACTIVE, CLOCK, Stage, Timer};

static BIND: RawSpinLock<Option<Publication>> = RawSpinLock::new(None);
static DEVICE: AtomicU64 = AtomicU64::new(0);
static INODE: AtomicU64 = AtomicU64::new(0);
static LOCK: AtomicU64 = AtomicU64::new(0);
// Reject unrelated scheduler events without taking the binding lock.
static SELECTED_THREAD: AtomicU64 = AtomicU64::new(0);

/// Identity retained by the release path until it delivers the selected wake.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WakeKey {
    window: u64,
    thread: u64,
    wait_generation: u64,
    release_ns: NonZeroU64,
}

struct Publication {
    key: WakeKey,
    wake_ns: Option<u64>,
    runnable_ns: Option<u64>,
    selected_ns: Option<u64>,
    on_cpu_ns: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
struct DeliveryOffsets {
    // Store offset + 1 so Option<DeliveryOffsets> has no extra tag.
    wake: NonZeroU32,
    runnable: u32,
    on_cpu: u32,
    selected: Option<NonZeroU32>,
}

impl Publication {
    fn delivery_offsets_ns(&self) -> Option<DeliveryOffsets> {
        let offset =
            |timestamp: u64| u32::try_from(timestamp.checked_sub(self.key.release_ns.get())?).ok();
        let encoded = |timestamp| NonZeroU32::new(offset(timestamp)?.checked_add(1)?);
        Some(DeliveryOffsets {
            wake: encoded(self.wake_ns?)?,
            runnable: offset(self.runnable_ns?)?,
            on_cpu: offset(self.on_cpu_ns?)?,
            selected: self.selected_ns.and_then(encoded),
        })
    }
}

/// Timing captured while the waiter still holds the target mutex's wait lock.
#[derive(Clone, Copy, Debug)]
pub struct ClaimSnapshot {
    release_ns: NonZeroU64,
    claim_ns: u64,
    // Keep the wait token small and preserve exact offsets in the common case.
    delivery_offsets_ns: Option<DeliveryOffsets>,
}

pub(super) fn reset(device: u64, inode: u64) {
    let mut publication = BIND.lock_irqsave();
    DEVICE.store(device, Ordering::Relaxed);
    INODE.store(inode, Ordering::Relaxed);
    LOCK.store(0, Ordering::Release);
    *publication = None;
    SELECTED_THREAD.store(0, Ordering::Release);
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
pub fn ownerless(lock: u64, thread: u64, wait_generation: u64) -> Option<WakeKey> {
    if LOCK.load(Ordering::Acquire) != lock || ACTIVE.load(Ordering::Acquire) == 0 {
        return None;
    }
    // The PI wait lock orders publication and claim. BIND also orders the
    // scheduler stamps and reset; its holders never acquire scheduler locks.
    let mut publication = BIND.lock_irqsave();
    let window = ACTIVE.load(Ordering::Acquire);
    if LOCK.load(Ordering::Relaxed) != lock || window == 0 {
        return None;
    }
    let key = WakeKey {
        window,
        thread,
        wait_generation,
        release_ns: NonZeroU64::new(CLOCK.get()?())?,
    };
    *publication = Some(Publication {
        key,
        wake_ns: None,
        runnable_ns: None,
        selected_ns: None,
        on_cpu_ns: None,
    });
    SELECTED_THREAD.store(thread, Ordering::Release);
    Some(key)
}

/// Records entry to wake delivery for this ownerless publication.
pub fn wake_enter(key: WakeKey) {
    let mut publication = BIND.lock_irqsave();
    if let Some(publication) = publication.as_mut()
        && publication.key == key
        && key.window == ACTIVE.load(Ordering::Acquire)
    {
        publication.wake_ns = CLOCK.get().map(|clock| clock());
    }
}

/// Records the selected thread's runnable publication before runqueue unlock.
/// The timestamp must use the same monotonic clock as this capture.
pub fn wake_publish(thread: u64, timestamp_ns: u64) {
    if SELECTED_THREAD.load(Ordering::Acquire) != thread || ACTIVE.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut publication = BIND.lock_irqsave();
    if let Some(publication) = publication.as_mut()
        && publication.key.thread == thread
        && publication.key.window == ACTIVE.load(Ordering::Acquire)
        && publication.wake_ns.is_some_and(|wake| wake <= timestamp_ns)
        && publication.runnable_ns.is_none()
    {
        publication.runnable_ns = Some(timestamp_ns);
    }
}

/// Records the first committed scheduler decision that switches to the selected waiter.
pub fn switch_selected(thread: u64) {
    if SELECTED_THREAD.load(Ordering::Acquire) != thread || ACTIVE.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut publication = BIND.lock_irqsave();
    if let Some(publication) = publication.as_mut()
        && publication.key.thread == thread
        && publication.key.window == ACTIVE.load(Ordering::Acquire)
        && publication.runnable_ns.is_some()
        && publication.selected_ns.is_none()
    {
        publication.selected_ns = CLOCK.get().map(|clock| clock());
    }
}

/// Records the first completed switch to the selected thread after wake publication.
pub fn on_cpu(thread: u64) {
    if SELECTED_THREAD.load(Ordering::Acquire) != thread || ACTIVE.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut publication = BIND.lock_irqsave();
    if let Some(publication) = publication.as_mut()
        && publication.key.thread == thread
        && publication.key.window == ACTIVE.load(Ordering::Acquire)
        && publication.runnable_ns.is_some()
        && publication.on_cpu_ns.is_none()
    {
        publication.on_cpu_ns = CLOCK.get().map(|clock| clock());
    }
}

/// Captures the last ownerless publication and successful claim under the wait lock.
pub fn claim(lock: u64, thread: u64, wait_generation: u64) -> Option<ClaimSnapshot> {
    if LOCK.load(Ordering::Acquire) != lock || ACTIVE.load(Ordering::Acquire) == 0 {
        return None;
    }
    let mut publication = BIND.lock_irqsave();
    let window = ACTIVE.load(Ordering::Acquire);
    if LOCK.load(Ordering::Relaxed) != lock || window == 0 {
        return None;
    }
    let publication = publication.take()?;
    SELECTED_THREAD.store(0, Ordering::Release);
    let key = publication.key;
    if key.window != window {
        return None;
    }
    Some(ClaimSnapshot {
        release_ns: key.release_ns,
        claim_ns: CLOCK.get()?(),
        delivery_offsets_ns: (key.thread == thread && key.wait_generation == wait_generation)
            .then(|| publication.delivery_offsets_ns())
            .flatten(),
    })
}

/// Aggregates a completed slow acquisition from the acquiring task.
pub fn finish(timer: Timer, lock: u64, snapshot: Option<ClaimSnapshot>) {
    let end = (timer.clock)();
    timer.record(lock, end, |shard| {
        let elapsed = end.saturating_sub(timer.start_ns);
        if let Some(snapshot) = snapshot.filter(|snapshot| {
            timer.start_ns <= snapshot.release_ns.get()
                && snapshot.release_ns.get() <= snapshot.claim_ns
                && snapshot.claim_ns <= end
        }) {
            let release = snapshot.release_ns.get();
            let claim = snapshot.claim_ns;
            for (stage, ns) in [
                (Stage::PiSlowPaired, elapsed),
                (Stage::PiBeforeHandoff, release - timer.start_ns),
                (Stage::PiHandoffToClaim, claim - release),
                (Stage::PiClaimToReturn, end - claim),
            ] {
                shard.stages[stage as usize].record(ns);
            }
            if let Some((wake, runnable, on_cpu, selected)) =
                snapshot.delivery_offsets_ns.map(|offsets| {
                    (
                        u64::from(offsets.wake.get() - 1),
                        u64::from(offsets.runnable),
                        u64::from(offsets.on_cpu),
                        offsets.selected.map(|stamp| u64::from(stamp.get() - 1)),
                    )
                })
                && wake <= runnable
                && runnable <= on_cpu
                && on_cpu <= claim - release
            {
                for (stage, ns) in [
                    (Stage::PiDeliverySplit, claim - release),
                    (Stage::PiReleaseToWake, wake),
                    (Stage::PiWakeToRunnable, runnable - wake),
                    (Stage::PiRunnableToOnCpu, on_cpu - runnable),
                    (Stage::PiOnCpuToClaim, claim - release - on_cpu),
                ] {
                    shard.stages[stage as usize].record(ns);
                }
                if let Some(selected) = selected
                    && runnable <= selected
                    && selected <= on_cpu
                {
                    for (stage, ns) in [
                        (Stage::PiDispatchSplit, on_cpu - runnable),
                        (Stage::PiRunnableToSelected, selected - runnable),
                        (Stage::PiSelectedToOnCpu, on_cpu - selected),
                    ] {
                        shard.stages[stage as usize].record(ns);
                    }
                } else {
                    shard.stages[Stage::PiDispatchUnsplit as usize].record(on_cpu - runnable);
                }
            } else {
                shard.stages[Stage::PiDeliveryUnsplit as usize].record(claim - release);
            }
        } else {
            shard.stages[Stage::PiSlowUnpaired as usize].record(elapsed);
        }
    });
}
