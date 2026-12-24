//! Kernel integration for the reusable cgroup domain model.

pub(crate) mod cpu;

use alloc::{string::String, sync::Arc};
use core::fmt::Write;

use ax_cgroup::{CgroupChildKind, CgroupError, CgroupForkGuard, CgroupNode, ProcessId};
pub use ax_cgroup::{relative_path, root};
use starry_signal::{SignalInfo, Signo};

use crate::{
    StarryError,
    task::{PidIdentity, PidIdentityId, PidView, ProcessData, Tgid, TgidNumber, UserTaskRef},
};

fn process_id(identity: &PidIdentity) -> ProcessId {
    ProcessId::new(identity.id().get()).expect("PID identity generation must be non-zero")
}

fn process_identity(process: ProcessId) -> Option<Arc<PidIdentity>> {
    let identity_id = PidIdentityId::try_from(process.get()).ok()?;
    crate::task::ROOT_PID_NS.lookup_identity(identity_id)
}

/// Attach the first userspace process by stable PID generation.
pub fn attach_initial_process(identity: &Arc<PidIdentity>) -> Result<(), CgroupError> {
    ax_cgroup::attach_initial_process(process_id(identity))
}

/// Reserve one task charge through the process-owned membership transaction.
pub fn begin_task(
    process: &ProcessData,
    child: &Arc<PidIdentity>,
    child_kind: CgroupChildKind,
) -> Result<CgroupForkGuard, CgroupError> {
    process.begin_cgroup_task(process_id(child), child_kind)
}

/// Reserve a process task directly in an explicit target cgroup.
pub fn begin_process_at(
    current: &UserTaskRef,
    target: Arc<CgroupNode>,
    child: &Arc<PidIdentity>,
) -> crate::StarryResult<CgroupForkGuard> {
    // A directory fd is not an open cgroup.procs file. Authorize the
    // caller at reservation time against both the source and destination.
    let _guard = cpu::CHANGE.lock();
    let caller = ProcsOpener::new(current);
    caller.authorize(&current.as_thread().proc_data.cgroup_node(), &target)?;
    caller.check_write(&target)?;
    Ok(ax_cgroup::begin_process_at(target, process_id(child))?)
}

/// Rename one exact task generation after execve de-threading.
pub fn rename_task(
    process: &ProcessData,
    old_task: &Arc<PidIdentity>,
    new_task: &Arc<PidIdentity>,
) -> Result<(), CgroupError> {
    process.rename_cgroup_task(process_id(old_task), process_id(new_task))
}

/// Initialize the cgroup hierarchy and task ledger.
pub fn init() {
    ax_cgroup::init();
    ax_fs_ng::file::install_cache_io(|read, dirtied, cancelled| {
        if let Some(view) = crate::task::try_current_user_irq_view() {
            view.record_cache_io(read, dirtied, cancelled);
        }
    });
    ax_fs_ng::file::install_cache_charge(
        |bytes, in_memory| {
            let kind = if in_memory {
                ax_cgroup::MemoryKind::Shmem
            } else {
                ax_cgroup::MemoryKind::File
            };
            let charge =
                charge_current(bytes, kind).map_err(|_| axfs_ng_vfs::VfsError::NoMemory)?;
            charge
                .map(|charge| {
                    alloc::boxed::Box::try_new(charge)
                        .map(|token| token as _)
                        .map_err(|_| axfs_ng_vfs::VfsError::NoMemory)
                })
                .transpose()
        },
        || {
            ax_cgroup::memory_active()
                && crate::task::try_current_user_irq_view()
                    .is_some_and(|view| view.has_memory_owner())
        },
    );
}

pub(crate) fn charge_current(
    bytes: usize,
    kind: ax_cgroup::MemoryKind,
) -> crate::StarryResult<Option<ax_cgroup::MemoryCharge>> {
    if !ax_cgroup::memory_active() {
        return Ok(None);
    }
    let Some(view) = crate::task::try_current_user_irq_view() else {
        return Ok(None);
    };
    view.charge_memory(bytes, kind)
}

pub fn controllers_text(node: &CgroupNode) -> String {
    node.available_controllers().join(" ") + "\n"
}

pub fn procs_text(current: &UserTaskRef, node: &CgroupNode) -> String {
    let mut text = String::new();
    let view = PidView::new(current.as_thread().active_pid_namespace());
    for process in node.members() {
        let Some(identity) = process_identity(process) else {
            continue;
        };
        if !identity.has_role::<Tgid>() {
            continue;
        }
        let Some(tgid) = view.visible_process_number(&identity) else {
            continue;
        };
        let _ = writeln!(text, "{tgid}");
    }
    text
}

pub fn subtree_control_text(node: &CgroupNode) -> String {
    node.enabled_subtree_controllers().join(" ") + "\n"
}

/// Open file descriptions retain their opener across dup, fork and credential
/// changes. PID numbers in the write still use the writer's active PID view.
pub(crate) struct ProcsOpener {
    root: Arc<CgroupNode>,
    cred: Arc<crate::task::Cred>,
}

impl ProcsOpener {
    pub(crate) fn new(current: &UserTaskRef) -> Self {
        let thread = current.as_thread();
        let ns = thread.proc_data.namespace_snapshot();
        let root = ns.cgroup_ns.lock_irqsave().root();
        Self {
            root,
            cred: thread.cred(),
        }
    }

    pub(crate) fn authorize(
        &self,
        source: &Arc<CgroupNode>,
        target: &Arc<CgroupNode>,
    ) -> crate::StarryResult<()> {
        let common = source
            .common_ancestor(target)
            .ok_or(StarryError::NotFound)?;
        if !self.root.contains_node(&common) {
            return Err(StarryError::NotFound);
        }
        // Delegation requires write permission at the common ancestor as
        // well as the destination's open-time DAC check.
        self.check_write(&common)
    }

    fn check_write(&self, node: &CgroupNode) -> crate::StarryResult<()> {
        let attr = node.permissions("cgroup.procs", 0o644);
        let bit = if self.cred.fsuid == attr.uid {
            0o200
        } else if self.cred.fsgid == attr.gid || self.cred.groups.contains(&attr.gid) {
            0o020
        } else {
            0o002
        };
        if attr.mode & bit == 0 && !self.cred.has_cap_dac_override() {
            return Err(StarryError::PermissionDenied);
        }
        Ok(())
    }
}

pub(crate) fn write_procs(
    current: &UserTaskRef,
    opener: &ProcsOpener,
    node: Arc<CgroupNode>,
    data: &[u8],
) -> Result<(), StarryError> {
    let local_pid = core::str::from_utf8(data)
        .map_err(|_| StarryError::InvalidInput)?
        .trim()
        .parse::<u32>()
        .map_err(|_| StarryError::InvalidInput)?;
    let identity = if local_pid == 0 {
        current.as_thread().proc_data.identity()
    } else {
        PidView::new(current.as_thread().active_pid_namespace())
            .resolve_process(TgidNumber::try_from(local_pid)?)?
    };
    let proc = identity.live_data().ok_or(StarryError::NoSuchProcess)?;
    let _guard = cpu::CHANGE.lock();
    opener.authorize(&proc.cgroup_node(), &node)?;
    let mut change = cpu::Placement::default();
    if ax_runtime::hal::cpu_num() > 1 {
        change.process(&proc, &node)?;
    }
    cpu::flush(&proc);
    proc.migrate_cgroup(node, opener)?;
    change.commit();
    Ok(())
}

pub fn write_subtree_control(node: &Arc<CgroupNode>, data: &[u8]) -> Result<(), StarryError> {
    let data = core::str::from_utf8(data).map_err(|_| StarryError::InvalidInput)?;
    cpu::write_control(node, data)
}

pub fn write_kill(node: &CgroupNode, data: &[u8]) -> Result<(), StarryError> {
    let data = core::str::from_utf8(data).map_err(|_| StarryError::InvalidInput)?;
    let kill = data
        .trim()
        .parse::<i32>()
        .map_err(|_| StarryError::InvalidInput)?;
    if kill != 1 {
        return Err(StarryError::OutOfRange);
    }

    for process in node.subtree_members() {
        let Some(identity) = process_identity(process) else {
            continue;
        };
        let Some(proc_data) = identity.live_data() else {
            continue;
        };
        let _ = crate::task::send_signal_to_process_data(
            &proc_data,
            Some(SignalInfo::new_kernel(Signo::SIGKILL)),
        );
    }
    Ok(())
}

pub fn pids_max_text(node: &CgroupNode) -> Result<String, StarryError> {
    node.pids_max_text().map_err(StarryError::from)
}

pub fn pids_current_text(node: &CgroupNode) -> Result<String, StarryError> {
    node.pids_current_text().map_err(StarryError::from)
}

pub fn pids_peak_text(node: &CgroupNode) -> Result<String, StarryError> {
    node.pids_peak_text().map_err(StarryError::from)
}

pub fn pids_events_text(node: &CgroupNode) -> Result<String, StarryError> {
    node.pids_events_text().map_err(StarryError::from)
}

pub fn write_pids_max(node: &CgroupNode, data: &[u8]) -> Result<(), StarryError> {
    let data = core::str::from_utf8(data).map_err(|_| StarryError::InvalidInput)?;
    node.write_pids_max(data).map_err(StarryError::from)
}
