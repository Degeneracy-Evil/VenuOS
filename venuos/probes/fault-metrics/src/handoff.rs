//! Measures one selected PI mutex during a fault metrics window.
use core::{
    num::NonZeroU64,
    sync::atomic::{AtomicU64, Ordering},
};

use ax_sync::RawSpinLock;

use super::{ACTIVE, CLOCK, Shard, Stage, Timer};

static BIND: RawSpinLock<Option<Publication>> = RawSpinLock::new(None);
static DEVICE: AtomicU64 = AtomicU64::new(0);
static INODE: AtomicU64 = AtomicU64::new(0);
static LOCK: AtomicU64 = AtomicU64::new(0);
// Reject unrelated scheduler events without taking the binding lock.
static SELECTED_THREAD: AtomicU64 = AtomicU64::new(0);
// Encodes the CPU index plus one until its first scheduler observation.
static PENDING_CPU: AtomicU64 = AtomicU64::new(0);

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
    target_cpu: Option<u32>,
    scheduler_entry_ns: Option<u64>,
    selected_ns: Option<u64>,
    on_cpu_ns: Option<u64>,
    execution_cpu: Option<u32>,
    balance: BalanceObservation,
}

#[derive(Clone, Copy, Debug)]
struct DeliveryOffsets {
    wake: Offset24,
    runnable: Offset24,
    on_cpu: Offset24,
    selected: Offset24,
    selection_kind: SelectionKind,
    selection_stamp: Offset24,
}

enum BalanceObservation {
    None,
    Single { target_cpu: u32, send_ns: u64 },
    Unmatched,
}

// The reserved enum values keep Option<DeliveryOffsets> within 16 bytes.
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
enum SelectionKind {
    SchedulerEntry,
    OtherCpuBalance,
    OtherCpu,
    MissingEntry,
    OutOfOrder,
}

/// Exact nanosecond offsets up to 16,777,214 ns. Zero encodes a missing stamp.
#[derive(Clone, Copy, Debug, Default)]
struct Offset24([u8; 3]);

impl Offset24 {
    fn encode(ns: u64) -> Option<Self> {
        let [lo, mid, hi, overflow] = u32::try_from(ns).ok()?.checked_add(1)?.to_le_bytes();
        (overflow == 0).then_some(Self([lo, mid, hi]))
    }

    fn decode(self) -> Option<u64> {
        let [lo, mid, hi] = self.0;
        u32::from_le_bytes([lo, mid, hi, 0])
            .checked_sub(1)
            .map(u64::from)
    }
}

impl Publication {
    fn delivery_offsets_ns(&self) -> Option<DeliveryOffsets> {
        let offset = |timestamp: u64| timestamp.checked_sub(self.key.release_ns.get());
        let short = |timestamp| Offset24::encode(offset(timestamp)?);
        let runnable = self.runnable_ns?;
        let (selection_kind, selection_stamp) = self.selection_observation(runnable);
        Some(DeliveryOffsets {
            wake: short(self.wake_ns?)?,
            runnable: short(runnable)?,
            on_cpu: short(self.on_cpu_ns?)?,
            selected: self.selected_ns.and_then(short).unwrap_or_default(),
            selection_kind,
            selection_stamp: selection_stamp.and_then(short).unwrap_or_default(),
        })
    }

    fn selection_observation(&self, runnable: u64) -> (SelectionKind, Option<u64>) {
        let before_selection =
            |stamp| runnable <= stamp && self.selected_ns.is_some_and(|selected| stamp <= selected);
        if self.target_cpu != self.execution_cpu {
            return match self.balance {
                BalanceObservation::Single {
                    target_cpu,
                    send_ns,
                } if self.execution_cpu == Some(target_cpu) && before_selection(send_ns) => {
                    (SelectionKind::OtherCpuBalance, Some(send_ns))
                }
                _ => (SelectionKind::OtherCpu, None),
            };
        }
        match self.scheduler_entry_ns {
            Some(entry) if before_selection(entry) => (SelectionKind::SchedulerEntry, Some(entry)),
            Some(_) => (SelectionKind::OutOfOrder, None),
            None => (SelectionKind::MissingEntry, None),
        }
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
    PENDING_CPU.store(0, Ordering::Release);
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
        target_cpu: None,
        scheduler_entry_ns: None,
        selected_ns: None,
        on_cpu_ns: None,
        execution_cpu: None,
        balance: BalanceObservation::None,
    });
    PENDING_CPU.store(0, Ordering::Release);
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
pub fn wake_publish(thread: u64, cpu: u32, timestamp_ns: u64) {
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
        publication.target_cpu = Some(cpu);
        PENDING_CPU.store(u64::from(cpu) + 1, Ordering::Release);
    }
}

/// Records the target CPU's first scheduler request observation after runnable publication.
pub fn scheduler_entry(cpu: u32) {
    if PENDING_CPU.load(Ordering::Acquire) != u64::from(cpu) + 1
        || ACTIVE.load(Ordering::Acquire) == 0
    {
        return;
    }
    let Some(clock) = CLOCK.get() else {
        return;
    };
    let entered = clock();
    let mut publication = BIND.lock_irqsave();
    if let Some(publication) = publication.as_mut()
        && publication.key.window == ACTIVE.load(Ordering::Acquire)
        && publication.target_cpu == Some(cpu)
        && publication
            .runnable_ns
            .is_some_and(|runnable| runnable <= entered)
        && publication.scheduler_entry_ns.is_none()
    {
        publication.scheduler_entry_ns = Some(entered);
        PENDING_CPU.store(0, Ordering::Release);
    }
}

/// Records a selected runnable waiter being handed off by load balancing.
pub fn balance_send(thread: u64, source_cpu: u32, target_cpu: u32) {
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
        publication.balance = match publication.balance {
            BalanceObservation::None if publication.target_cpu == Some(source_cpu) => {
                CLOCK.get().map_or(BalanceObservation::Unmatched, |clock| {
                    BalanceObservation::Single {
                        target_cpu,
                        send_ns: clock(),
                    }
                })
            }
            _ => BalanceObservation::Unmatched,
        };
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
pub fn on_cpu(thread: u64, cpu: u32) {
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
        publication.execution_cpu = Some(cpu);
        PENDING_CPU.store(0, Ordering::Release);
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
    PENDING_CPU.store(0, Ordering::Release);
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
            if let Some((wake, runnable, on_cpu, offsets)) =
                snapshot.delivery_offsets_ns.and_then(|offsets| {
                    Some((
                        offsets.wake.decode()?,
                        offsets.runnable.decode()?,
                        offsets.on_cpu.decode()?,
                        offsets,
                    ))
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
                if let Some(selected) = offsets.selected.decode()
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
                    record_selection(shard, runnable, selected, offsets);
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

fn record_selection(shard: &mut Shard, runnable: u64, selected: u64, offsets: DeliveryOffsets) {
    let total = selected - runnable;
    let stamp = offsets
        .selection_stamp
        .decode()
        .filter(|&stamp| runnable <= stamp && stamp <= selected);
    let reason = match (offsets.selection_kind, stamp) {
        (SelectionKind::SchedulerEntry, Some(entry)) => {
            for (stage, ns) in [
                (Stage::PiSelectionSplit, total),
                (Stage::PiRunnableToScheduler, entry - runnable),
                (Stage::PiSchedulerToSelected, selected - entry),
            ] {
                shard.stages[stage as usize].record(ns);
            }
            return;
        }
        (SelectionKind::OtherCpuBalance, Some(send)) => {
            for (stage, ns) in [
                (Stage::PiOtherCpuBalanceSplit, total),
                (Stage::PiRunnableToBalanceSend, send - runnable),
                (Stage::PiBalanceSendToSelected, selected - send),
            ] {
                shard.stages[stage as usize].record(ns);
            }
            Stage::PiSelectionOtherCpu
        }
        (SelectionKind::OtherCpu | SelectionKind::OtherCpuBalance, _) => {
            shard.stages[Stage::PiOtherCpuBalanceUnsplit as usize].record(total);
            Stage::PiSelectionOtherCpu
        }
        (SelectionKind::MissingEntry, _) => Stage::PiSelectionMissingEntry,
        (SelectionKind::OutOfOrder | SelectionKind::SchedulerEntry, _) => {
            Stage::PiSelectionOutOfOrder
        }
    };
    shard.stages[reason as usize].record(total);
    shard.stages[Stage::PiSelectionUnsplit as usize].record(total);
}
