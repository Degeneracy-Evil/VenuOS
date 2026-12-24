use alloc::{borrow::Cow, sync::Arc};

use ax_fs_ng::MountNamespace as FsMountNamespace;
use axpoll::{IoEvents, Pollable};
use linux_raw_sys::general::{
    CLONE_NEWCGROUP, CLONE_NEWIPC, CLONE_NEWNET, CLONE_NEWNS, CLONE_NEWPID, CLONE_NEWTIME,
    CLONE_NEWUSER, CLONE_NEWUTS,
};

use super::FileLike;
use crate::{
    StarryResult,
    namespace::{
        CgroupNamespace, IpcNamespace, MntNamespace as ProxyMntNamespace, NetNamespace,
        UserNamespace, UtNamespace,
    },
    sync::RawSpinLock,
};

/// A file descriptor that references a specific kernel namespace.
///
/// Created by opening a file under `/proc/<pid>/ns/<type>`.  The fd is
/// passed to `setns(2)` to join the referenced namespace.
pub enum NsFd {
    Uts(Arc<RawSpinLock<UtNamespace>>),
    Ipc(Arc<RawSpinLock<IpcNamespace>>),
    Mnt {
        ns: Arc<RawSpinLock<ProxyMntNamespace>>,
        fs_ns: Arc<FsMountNamespace>,
    },
    Pid(crate::namespace::PidNamespaceRef),
    Time(Arc<crate::namespace::TimeNamespace>),
    Net(Arc<RawSpinLock<NetNamespace>>),
    User(Arc<RawSpinLock<UserNamespace>>),
    Cgroup(Arc<RawSpinLock<CgroupNamespace>>),
}

impl NsFd {
    /// Return the `CLONE_NEW*` constant for this namespace.
    pub fn ns_type(&self) -> u32 {
        match self {
            NsFd::Uts(_) => CLONE_NEWUTS,
            NsFd::Ipc(_) => CLONE_NEWIPC,
            NsFd::Mnt { .. } => CLONE_NEWNS,
            NsFd::Pid(_) => CLONE_NEWPID,
            NsFd::Time(_) => CLONE_NEWTIME,
            NsFd::Net(_) => CLONE_NEWNET,
            NsFd::User(_) => CLONE_NEWUSER,
            NsFd::Cgroup(_) => CLONE_NEWCGROUP,
        }
    }
}

impl FileLike for NsFd {
    fn validate_write_access(&self) -> StarryResult {
        Err(crate::StarryError::InvalidInput)
    }

    fn ioctl(
        &self,
        current: &crate::task::UserTaskRef,
        cmd: u32,
        arg: usize,
    ) -> StarryResult<usize> {
        use crate::{StarryError, mm::VmMutPtr};
        const NS_GET_USERNS: u32 = 0xb701;
        const NS_GET_PARENT: u32 = 0xb702;
        const NS_GET_NSTYPE: u32 = 0xb703;
        const NS_GET_OWNER_UID: u32 = 0xb704;
        const DENIED: StarryError = StarryError::OperationNotPermitted;
        let thread = current.as_thread();
        let observer = thread.proc_data.namespace_snapshot().user_ns.clone();
        let related = match cmd {
            NS_GET_NSTYPE => return Ok(self.ns_type() as usize),
            NS_GET_OWNER_UID => {
                let Self::User(ns) = self else {
                    return Err(StarryError::InvalidInput);
                };
                let uid = ns.lock_irqsave().owner_uid;
                let uid = observer.lock_irqsave().map(false).visible(uid);
                (arg as *mut u32).vm_write(current, uid)?;
                return Ok(0);
            }
            NS_GET_PARENT if matches!(self, Self::Pid(_)) => {
                let Self::Pid(pid) = self else { unreachable!() };
                let parent = pid.parent().ok_or(DENIED)?;
                let active = thread.active_pid_namespace();
                let mut ns = parent.clone();
                while !Arc::ptr_eq(&ns, &active) {
                    ns = ns.parent().ok_or(DENIED)?;
                }
                Self::Pid(parent)
            }
            NS_GET_PARENT | NS_GET_USERNS => {
                let owner = match self {
                    Self::User(ns) => ns.lock_irqsave().parent.clone().ok_or(DENIED)?,
                    _ if cmd == NS_GET_PARENT => return Err(StarryError::InvalidInput),
                    Self::Mnt { ns, .. } => ns.lock_irqsave().owner.clone(),
                    Self::Net(ns) => ns.lock_irqsave().owner.clone(),
                    Self::Ipc(ns) => ns.lock_irqsave().owner.clone(),
                    Self::Uts(ns) => ns.lock_irqsave().owner.clone(),
                    Self::Cgroup(ns) => ns.lock_irqsave().owner.clone(),
                    Self::Pid(ns) => ns.owner.clone(),
                    Self::Time(ns) => ns.owner.clone(),
                };
                // A namespace fd retained across unshare must never allow a
                // walk above the caller's current user namespace.
                let mut ns = owner.clone();
                while !Arc::ptr_eq(&ns, &observer) {
                    let parent = ns.lock_irqsave().parent.clone().ok_or(DENIED)?;
                    ns = parent;
                }
                Self::User(owner)
            }
            _ => return Err(StarryError::NotATty),
        };
        Ok(related.add_to_fd_table(true)? as usize)
    }

    fn path(&self) -> Cow<'_, str> {
        match self {
            NsFd::Uts(_) => "anon_inode:[uts_ns]".into(),
            NsFd::Ipc(_) => "anon_inode:[ipc_ns]".into(),
            NsFd::Mnt { .. } => "anon_inode:[mnt_ns]".into(),
            NsFd::Pid(_) => "anon_inode:[pid_ns]".into(),
            NsFd::Time(_) => "anon_inode:[time_ns]".into(),
            NsFd::Net(_) => "anon_inode:[net_ns]".into(),
            NsFd::User(_) => "anon_inode:[user_ns]".into(),
            NsFd::Cgroup(_) => "anon_inode:[cgroup_ns]".into(),
        }
    }

    fn stat(&self) -> StarryResult<super::Kstat> {
        let ino = match self {
            NsFd::Uts(ns) => ns.lock_irqsave().id,
            NsFd::Ipc(ns) => ns.lock_irqsave().ns_id,
            NsFd::Mnt { ns, .. } => ns.lock_irqsave().id(),
            NsFd::Pid(ns) => ns.id().get(),
            NsFd::Time(ns) => ns.id,
            NsFd::Net(ns) => ns.lock_irqsave().ns_id,
            NsFd::User(ns) => ns.lock_irqsave().id,
            NsFd::Cgroup(ns) => ns.lock_irqsave().id(),
        };
        Ok(super::Kstat {
            ino,
            mode: 0o100_444, // S_IFREG | 0444
            nlink: 1,
            blksize: 4096,
            ..super::Kstat::default()
        })
    }
}

impl Pollable for NsFd {
    fn poll(&self) -> IoEvents {
        IoEvents::empty()
    }

    unsafe fn register_shared(
        &self,
        _sink: &mut dyn axpoll::SharedRegistrationSink,
        _events: IoEvents,
    ) {
    }
}
