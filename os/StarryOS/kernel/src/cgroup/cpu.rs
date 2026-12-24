//! Bridge unified cpusets to the scheduler's per-thread affinity.
use alloc::{string::String, sync::Arc, vec::Vec};

use ax_cgroup::CgroupNode;
use ax_runtime::hal;
use ax_std::os::arceos::task::{
    sched::{CpuId, CpuSet},
    thread::{TaskError, ThreadHandle},
};

use crate::{
    StarryError, StarryResult,
    sync::Mutex,
    task::{ProcessData, UserTaskRef, get_task_by_number},
};

// Scheduler placement can sleep. Serialize configuration, movement and user
// affinity changes without holding the IRQ-off cgroup ledger lock.
pub(crate) static CHANGE: Mutex<()> = Mutex::new(());

fn visit_threads(
    proc: &ProcessData,
    mut visit: impl FnMut(&UserTaskRef) -> StarryResult<()>,
) -> StarryResult<()> {
    for tid in proc.proc.threads() {
        if let Ok(task) = get_task_by_number(tid)
            && core::ptr::eq(task.as_thread().proc_data.as_ref(), proc)
        {
            visit(&task)?;
        }
    }
    Ok(())
}

pub(crate) fn flush(proc: &ProcessData) {
    let _ = visit_threads(proc, |task| {
        task.as_thread().commit_cpu_time_now();
        Ok(())
    });
}

fn flush_subtree(node: &CgroupNode) {
    for id in node.subtree_members() {
        if let Some(proc) = super::process_identity(id).and_then(|pid| pid.live_data()) {
            flush(&proc);
        }
    }
}

pub(crate) fn stat(node: &CgroupNode) -> String {
    flush_subtree(node);
    node.cpu_stat_at(hal::time::monotonic_time_nanos())
}

pub(crate) fn write_max(node: &CgroupNode, text: &str) -> StarryResult<()> {
    let _guard = CHANGE.lock();
    flush_subtree(node);
    Ok(node.set_cpu_max(text, hal::time::monotonic_time_nanos())?)
}

/// Wait only outside scheduling, accounting and cgroup locks. Recheck the
/// current membership periodically so migration or lifting a quota takes
/// effect without waiting for the entire (up to one second) window.
pub(crate) fn throttle(task: &UserTaskRef) {
    use crate::task::future::{UserWaitOutcome, block_on_user_timeout};
    let thread = task.as_thread();
    loop {
        thread.commit_cpu_time_now();
        let node = thread.proc_data.cgroup_node();
        let delay = node.cpu_delay_ns(hal::time::monotonic_time_nanos());
        if delay == 0 {
            return;
        }
        drop(node);
        let wait = core::time::Duration::from_nanos(delay.min(10_000_000));
        if matches!(
            block_on_user_timeout(task, Some(wait), core::future::pending::<()>()),
            UserWaitOutcome::Interrupted
        ) {
            return;
        }
    }
}

/// A new user request must intersect the cpuset. A placement change may
/// temporarily override a disjoint request, restoring it on a later expansion.
pub(crate) fn allowed(
    node: &Arc<CgroupNode>,
    request: Option<&CpuSet>,
    strict: bool,
) -> StarryResult<CpuSet> {
    let count = hal::cpu_num();
    let cpus = node.effective_set(false, count);
    let mut mask = CpuSet::empty(count);
    let mut any = false;
    for &id in &cpus {
        let cpu = CpuId::new(id as u32);
        if request.is_none_or(|set| set.contains(cpu)) {
            mask.insert(cpu);
            any = true;
        }
    }
    if !any {
        if strict {
            return Err(StarryError::InvalidInput);
        }
        for id in cpus {
            mask.insert(CpuId::new(id as u32));
        }
    }
    Ok(mask)
}

#[derive(Default)]
pub(crate) struct Placement(Vec<(ThreadHandle, CpuSet)>);

impl Placement {
    fn task(&mut self, task: &UserTaskRef, group: &Arc<CgroupNode>) -> StarryResult<()> {
        let requested = task.as_thread().requested_affinity.lock_irqsave().clone();
        let mask = allowed(group, requested.as_deref(), false)?;
        let place = || -> Result<_, TaskError> {
            let handle = ThreadHandle::lookup(task.id())?;
            let previous = handle.affinity()?;
            if previous != mask {
                handle.set_affinity_and_wait(mask)?;
                self.0.push((handle, previous));
            }
            Ok(())
        };
        match place() {
            Ok(()) | Err(TaskError::StaleThreadId) => Ok(()),
            Err(_) => Err(StarryError::ResourceBusy),
        }
    }

    pub(crate) fn process(
        &mut self,
        proc: &ProcessData,
        group: &Arc<CgroupNode>,
    ) -> StarryResult<()> {
        visit_threads(proc, |task| self.task(task, group))
    }

    fn subtree(&mut self, node: &Arc<CgroupNode>) -> StarryResult<()> {
        for id in node.subtree_members() {
            if let Some(proc) = super::process_identity(id).and_then(|pid| pid.live_data()) {
                self.process(&proc, &proc.cgroup_node())?;
            }
        }
        Ok(())
    }

    pub(crate) fn commit(mut self) {
        self.0.clear();
    }
}

impl Drop for Placement {
    fn drop(&mut self) {
        while let Some((handle, mask)) = self.0.pop() {
            let _ = handle.set_affinity_and_wait(mask);
        }
    }
}

// Recheck once after publication so even a clone prepared concurrently with
// a cpuset update obeys the effective mask before its first user instruction.
pub(crate) fn attach(task: &UserTaskRef) -> StarryResult<()> {
    let _guard = CHANGE.lock();
    let mut change = Placement::default();
    change.task(task, &task.as_thread().proc_data.cgroup_node())?;
    change.commit();
    Ok(())
}

pub(crate) fn write_mask(node: &Arc<CgroupNode>, mems: bool, text: &str) -> StarryResult<()> {
    let _guard = CHANGE.lock();
    let count = if mems { 1 } else { hal::cpu_num() };
    let old = node.cpuset_text(mems, count, false);
    node.set_cpuset(mems, count, text)?;
    if !mems {
        let mut change = Placement::default();
        if let Err(error) = change.subtree(node) {
            node.set_cpuset(false, count, &old)?;
            return Err(error);
        }
        change.commit();
    }
    Ok(())
}

pub(super) fn write_control(node: &Arc<CgroupNode>, text: &str) -> StarryResult<()> {
    let _guard = CHANGE.lock();
    let old = node.enabled_subtree_controllers();
    node.write_subtree_control(text)?;
    let new = node.enabled_subtree_controllers();
    if old.contains(&"cpuset") != new.contains(&"cpuset") {
        let mut change = Placement::default();
        if let Err(error) = change.subtree(node) {
            let mut restore = String::new();
            for name in new.iter().filter(|name| !old.contains(name)) {
                restore.push_str(&alloc::format!("-{name} "));
            }
            for name in old.iter().filter(|name| !new.contains(name)) {
                restore.push_str(&alloc::format!("+{name} "));
            }
            node.write_subtree_control(&restore)?;
            return Err(error);
        }
        change.commit();
    }
    Ok(())
}
