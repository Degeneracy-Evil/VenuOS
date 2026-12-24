//! The `/dev/mqueue` pseudo filesystem (Linux `mqueuefs`).
//!
//! Each open POSIX message queue appears as a regular file whose name is the
//! queue name without the leading `/`. Reading the file yields the Linux
//! status line
//!
//! ```text
//! QSIZE:<bytes> NOTIFY:<n> SIGNO:<n> NOTIFY_PID:<pid>
//! ```
//!
//! The directory listing is built on demand from the live queue registry, so
//! it always reflects the current set of queues.

use alloc::{
    borrow::Cow,
    boxed::Box,
    sync::{Arc, Weak},
};

use axfs_ng_vfs::{Filesystem, NodePermission, VfsError, VfsResult};

use crate::{
    ipc::mqueue::{MessageQueue, MqNamespace, charge_open_bytes, validate_name},
    namespace::IpcNamespace,
    pseudofs::{NodeOpsMux, SimpleDir, SimpleDirOps, SimpleFile, SimpleFileOps, SimpleFs},
    sync::RawSpinLock,
    task::current_user_task,
};

/// mqueuefs magic (Linux `MQUEUE_MAGIC`, `0x19800202`).
const MQUEUE_MAGIC: u32 = 0x1980_0202;

/// Root directory of `/dev/mqueue`: one file per registered queue.
struct MqueueDir {
    fs: Arc<SimpleFs>,
    namespace: Arc<MqNamespace>,
    // An mqueue mount pins existing queue inodes, not the IPC namespace.
    owner: Weak<RawSpinLock<IpcNamespace>>,
}

impl SimpleDirOps for MqueueDir {
    fn child_names<'a>(&'a self) -> Box<dyn Iterator<Item = Cow<'a, str>> + 'a> {
        Box::new(self.namespace.registry_names().into_iter().map(Cow::Owned))
    }

    fn lookup_child(&self, name: &str) -> VfsResult<NodeOpsMux> {
        let queue = self
            .namespace
            .lookup_by_short_name(name)
            .ok_or(VfsError::NotFound)?;
        self.file(queue)
    }

    fn directory_mode(&self) -> u16 {
        0o1777
    }

    fn create_file(
        &self,
        name: &str,
        mode: NodePermission,
        uid: u32,
        gid: u32,
    ) -> VfsResult<NodeOpsMux> {
        let _owner = self.owner.upgrade().ok_or(VfsError::PermissionDenied)?;
        let key = alloc::format!("/{}", validate_name(name)?);
        let task = current_user_task();
        let thread = task.as_thread();
        let limit = thread
            .proc_data
            .rlimit_current(linux_raw_sys::general::RLIMIT_MSGQUEUE);
        let privileged = thread.cred().has_cap_sys_resource();
        let ns = &self.namespace;
        let mut registry = ns.registry.lock();
        if registry.contains_key(&key) {
            return Err(VfsError::AlreadyExists);
        }
        if !privileged && ns.queues_count() >= ns.queues_max() {
            return Err(VfsError::StorageFull);
        }
        let (max, size) = (ns.msg_default(), ns.msgsize_default());
        let charged = charge_open_bytes(uid, limit, max, size)?;
        let queue = MessageQueue::new(ns, max, size, mode.bits() as u16 & 0o777, uid, gid, charged);
        let file = self.file(queue.clone())?;
        registry.insert(key, queue);
        Ok(file)
    }

    fn unlink_file(&self, name: &str) -> VfsResult<()> {
        let task = current_user_task();
        let cred = task.as_thread().cred();
        self.namespace.unlink(
            &alloc::format!("/{name}"),
            cred.fsuid,
            cred.has_cap_fowner(),
        )?;
        Ok(())
    }

    fn is_cacheable(&self) -> bool {
        false
    }
}

struct QueueFile(Arc<MessageQueue>);
impl SimpleFileOps for QueueFile {
    fn read_all(&self) -> VfsResult<Cow<'_, [u8]>> {
        Ok(Cow::Owned(self.0.status_line().into_bytes()))
    }

    fn message_queue(&self) -> Option<Arc<MessageQueue>> {
        Some(self.0.clone())
    }
}

impl MqueueDir {
    fn file(&self, queue: Arc<MessageQueue>) -> VfsResult<NodeOpsMux> {
        let file = SimpleFile::new_regular(self.fs.clone(), QueueFile(queue.clone()));
        // Report the mqueue inode's real metadata (Linux `mqueue_get_inode`
        // stamps `i_mode`/`i_uid`/`i_gid` and the inode times), so `stat` on
        // `/dev/mqueue/<name>` and a directory listing show the owning queue's
        // permission mode, creator uid/gid and maintained timestamps rather
        // than the pseudofs defaults.
        let (atime, ctime, mtime) = queue.times();
        file.set_attrs(
            NodePermission::from_bits_truncate(queue.mode()),
            queue.uid(),
            queue.gid(),
            atime,
            mtime,
            ctime,
        );
        // Linux `mqueue_get_inode` fixes the mqueuefs file's `i_size` at
        // `FILENT_SIZE` (80), the documented width of the `QSIZE:...NOTIFY_PID:...`
        // status line, not the live length of the rendered line. Report that so
        // `stat("/dev/mqueue/<name>")` matches Linux (st_size == 80).
        file.set_fixed_size(queue.inode_size());
        Ok(NodeOpsMux::File(file))
    }
}

/// Build the mqueuefs filesystem for mounting at `/dev/mqueue`.
pub(crate) fn new_mqueuefs(ipc: &Arc<RawSpinLock<IpcNamespace>>) -> Filesystem {
    let owner = Arc::downgrade(ipc);
    let namespace = ipc.lock_irqsave().mqueue.clone();
    SimpleFs::new_with("mqueue".into(), MQUEUE_MAGIC, move |fs| {
        SimpleDir::new_maker(
            fs.clone(),
            Arc::new(MqueueDir {
                fs,
                namespace,
                owner,
            }),
        )
    })
}
