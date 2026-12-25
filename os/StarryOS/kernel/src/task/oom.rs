//! Recovery for demand faults that failed outside a memory cgroup.
//! Never enter from a syscall copy, an allocator callback or with a pinned MM.

use alloc::sync::Arc;
use core::{
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};

use ax_memory_addr::{PAGE_SIZE_4K, VirtAddr};
use starry_signal::{SignalInfo, Signo};

use super::{PidNumber, ProcessData, ROOT_PID_NS, Tgid, Thread, send_signal_to_process_data};
use crate::mm::AddressSpaceId;

static SELECTING: AtomicBool = AtomicBool::new(false);
static NEXT_SELECTION: AtomicU64 = AtomicU64::new(0);
const REAPER_GRACE_NS: u64 = 100_000_000;
const RECLAIM_PAGES: usize = 256;

pub(super) fn under_pressure() -> bool {
    let reserve = ax_alloc::page_reserve(ax_alloc::UsageKind::VirtMem);
    reserve != 0 && ax_alloc::global_allocator().available_pages() <= reserve + RECLAIM_PAGES
}

fn score(pid: u32, adj: i32, resident: u64, total: u64) -> Option<i64> {
    if pid <= 1 || adj <= -1000 {
        return None;
    }
    Some(resident as i64 + adj as i64 * total as i64 / 1000)
}

struct Victim {
    process: Arc<ProcessData>,
    mm: AddressSpaceId,
    score: i64,
}

fn select_victim(thread: &Thread, fault_mm: AddressSpaceId, global: bool) -> Option<Victim> {
    let total = (ax_runtime::hal::mem::total_ram_size() / PAGE_SIZE_4K) as u64;
    let mut best = score(
        thread.proc_data.proc.pid().get(),
        thread.oom_score_adj(),
        0,
        total,
    )
    .map(|score| Victim {
        process: thread.proc_data.clone(),
        mm: fault_mm,
        score,
    });
    // A failed allocation with ample physical memory (e.g. a local
    // resource limit) is not grounds for killing an unrelated process.
    if !global {
        return best;
    }
    let mut cursor = PidNumber::new(1)?;
    while let Some((pid, identity)) = ROOT_PID_NS.next_published(cursor) {
        cursor = pid;
        if !identity.has_role::<Tgid>() {
            continue;
        }
        let Some(task) = identity.live_task() else {
            continue;
        };
        let candidate = task.as_thread();
        let proc = &candidate.proc_data;
        if candidate.pending_exit() || proc.signal.group_exit_status().is_some() {
            continue;
        }
        let Ok(mm) = proc.pin_aspace() else { continue };
        // Both direct swap and the background reclaimer may be scanning
        // the largest MM. Skipping a busy lock can kill its small parent.
        // No PID lock or other MM lock is held across this sleepable read.
        let resident = mm.lock().resident_page_counts().total();
        let Some(points) = score(pid.get(), candidate.oom_score_adj(), resident, total) else {
            continue;
        };
        if best.as_ref().is_none_or(|v| {
            points > v.score || (points == v.score && Arc::ptr_eq(proc, &thread.proc_data))
        }) {
            best = Some(Victim {
                process: proc.clone(),
                mm: mm.id(),
                score: points,
            });
        }
    }
    best
}

fn select_and_signal(thread: &Thread, fault_mm: AddressSpaceId, addr: VirtAddr) -> bool {
    let now = ax_runtime::hal::time::monotonic_time_nanos();
    if now < NEXT_SELECTION.load(Ordering::Acquire) {
        return false;
    }
    let global = under_pressure();
    let Some(victim) = select_victim(thread, fault_mm, global) else {
        return false;
    };
    // The Arc protects against PID reuse. Recheck the MM generation in
    // case exec raced the scan, then drop the pin before sending SIGKILL.
    if victim
        .process
        .pin_aspace()
        .ok()
        .is_none_or(|mm| mm.id() != victim.mm)
        || victim.process.signal.group_exit_status().is_some()
        || (global && !under_pressure())
    {
        return false;
    }
    if send_signal_to_process_data(
        &victim.process,
        Some(SignalInfo::new_kernel(Signo::SIGKILL)),
    )
    .is_err()
    {
        return false;
    }
    warn!(
        "OOM fault pid={} addr={addr:?} free_pages={} victim={} mm={}",
        thread.proc_data.proc.pid(),
        ax_alloc::global_allocator().available_pages(),
        victim.process.proc.pid(),
        victim.mm.get()
    );
    NEXT_SELECTION.store(now.saturating_add(REAPER_GRACE_NS), Ordering::Release);
    Arc::ptr_eq(&victim.process, &thread.proc_data)
}

/// Return true only for a bounded retry in the same fault transaction.
/// A remote victim needs time to run exit and the sleepable MM reclaimer.
#[cold]
pub(super) fn recover_fault(
    thread: &Thread,
    fault_mm: AddressSpaceId,
    addr: VirtAddr,
    retried: bool,
) -> bool {
    if thread.pending_exit() || thread.proc_data.signal.group_exit_status().is_some() {
        return false;
    }
    if !retried {
        static FAILURES: AtomicU64 = AtomicU64::new(0);
        let n = FAILURES.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        if n.is_power_of_two() {
            warn!(
                "OOM retry #{n} pid={} mm={} addr={addr:?} free_pages={}",
                thread.proc_data.proc.pid(),
                fault_mm.get(),
                ax_alloc::global_allocator().available_pages()
            );
        }
        ax_alloc::try_page_reclaim(RECLAIM_PAGES);
        super::sleep(Duration::from_millis(10));
        return true;
    }
    if SELECTING
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_ok()
    {
        let killed_self = select_and_signal(thread, fault_mm, addr);
        SELECTING.store(false, Ordering::Release);
        if killed_self {
            return false;
        }
    }
    super::sleep(Duration::from_millis(20));
    false
}

#[cfg(test)]
mod tests {
    use super::score;
    #[test]
    fn protect_init_and_immune_tasks_and_weight_resident_pages() {
        assert_eq!(score(1, 1000, 4000, 4096), None);
        assert_eq!(score(2, -1000, 4000, 4096), None);
        assert!(score(2, 0, 3000, 4096) > score(3, 0, 128, 4096));
        assert!(score(2, -500, 2000, 4096) < score(3, 0, 128, 4096));
    }
}
