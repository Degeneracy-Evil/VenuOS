use alloc::{
    borrow::ToOwned,
    collections::BTreeMap,
    string::String,
    sync::{Arc, Weak},
    vec::Vec,
};
use core::{
    any::Any,
    borrow::Borrow,
    cmp::Ordering,
    sync::atomic::{AtomicU64, Ordering as AtomicOrdering},
};

use axfs_ng_vfs::{
    DeviceId, DirEntry, DirEntrySink, DirNode, DirNodeOps, DirectoryCursor, FileNode, FileNodeOps,
    FileRangeOperation, Filesystem, FilesystemMountLease, FilesystemOps, Metadata, MetadataUpdate,
    NodeFlags, NodeOps, NodePermission, NodeType, PreallocationMode, Reference, RenameOptions,
    StatFs, TypeMap, VfsError, VfsResult, WeakDirEntry, XattrOps, XattrSetMode,
};
use axpoll::{IoEvents, Pollable};
use hashbrown::HashMap;
use slab::Slab;

use crate::os::sync::{Mutex, RawSpinLock};

const TMPFS_MAGIC: u32 = 0x0102_1994;
const RAMFS_MAGIC: u32 = 0x8584_58f6;
const STATFS_BLOCK_SIZE: u64 = 4096;
const DEFAULT_TMPFS_SIZE: u64 = 4 * 1024 * 1024 * 1024;

const TMPFS_NESTED_DIR_ENTRIES_SUBCLASS: u32 = 1;
// A moved or replaced child may be locked under both rename parents.
const TMPFS_CHILD_DIR_ENTRIES_SUBCLASS: u32 = 2;

#[derive(PartialEq, Eq, Hash, Clone)]
struct FileName(Arc<str>);

impl PartialOrd for FileName {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FileName {
    fn cmp(&self, other: &Self) -> Ordering {
        fn index(s: &str) -> u8 {
            match s {
                "." => 0,
                ".." => 1,
                _ => 2,
            }
        }
        (index(self.0.as_ref()), self.0.as_ref()).cmp(&(index(other.0.as_ref()), other.0.as_ref()))
    }
}

impl<T> From<T> for FileName
where
    T: Into<String>,
{
    fn from(name: T) -> Self {
        Self(Arc::from(name.into().into_boxed_str()))
    }
}

impl Borrow<str> for FileName {
    fn borrow(&self) -> &str {
        self.0.as_ref()
    }
}

/// A simple in-memory filesystem that supports basic file operations.
pub struct MemoryFs {
    self_ref: Weak<Self>,
    name: &'static str,
    fs_type: u32,
    size_limit: Option<u64>,
    block_quota: bool,
    used_bytes: AtomicU64,
    // Inodes may be released from atomic cleanup paths, so the slab and
    // metadata locks must not sleep.
    inodes: RawSpinLock<Slab<Arc<Inode>>>,
    // root_dir() is used while mounting pseudofs during early startup, before
    // Starry has reached a sleepable task context.
    root: RawSpinLock<Option<WeakDirEntry>>,
    mount_lease: RawSpinLock<Weak<MemoryMountLease>>,
    // Serialize changes to existing directory parent links. Single-directory
    // operations continue to use just the directory entries lock.
    topology: RawSpinLock<()>,
}

#[derive(Debug)]
struct MemoryMountLease {
    filesystem: Arc<MemoryFs>,
}

impl core::fmt::Debug for MemoryFs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MemoryFs")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl FilesystemMountLease for MemoryMountLease {}

impl Drop for MemoryMountLease {
    fn drop(&mut self) {
        let last_lease = self.filesystem.mount_lease.lock_irqsave().strong_count() == 0;
        if !last_lease {
            return;
        }
        let root = self
            .filesystem
            .root
            .lock_irqsave()
            .as_ref()
            .and_then(WeakDirEntry::upgrade);
        if let Some(root) = root {
            root.as_dir()
                .expect("memory root directory")
                .clear_cached_entries();
        }
    }
}

impl Drop for MemoryFs {
    fn drop(&mut self) {
        log::info!(
            "releasing decoded {} filesystem ({} file bytes)",
            self.name,
            self.used_bytes.load(AtomicOrdering::Relaxed)
        );
    }
}

impl MemoryFs {
    /// Creates a new empty memory filesystem.
    #[allow(clippy::new_ret_no_self)]
    pub fn new() -> Filesystem {
        let (fs, handle) = Self::new_with_handle_and_limit(None);
        drop(handle);
        fs
    }

    /// Creates an empty tmpfs instance with a logical size limit.
    pub fn new_with_size_limit(size_limit: u64) -> Filesystem {
        let (fs, handle) = Self::new_with_handle_and_limit(Some(size_limit));
        drop(handle);
        fs
    }

    /// Creates an empty ramfs instance with the Linux-visible ramfs identity.
    pub fn new_ramfs() -> Filesystem {
        let (fs, handle) = Self::new_named_with_handle("ramfs", RAMFS_MAGIC, None, false);
        drop(handle);
        fs
    }

    /// Creates a new empty memory filesystem and returns a handle to the
    /// underlying `MemoryFs` so callers can create anonymous (unlinked) nodes.
    pub fn new_with_handle() -> (Filesystem, Arc<Self>) {
        Self::new_with_handle_and_limit(None)
    }

    fn new_with_handle_and_limit(size_limit: Option<u64>) -> (Filesystem, Arc<Self>) {
        Self::new_named_with_handle("tmpfs", TMPFS_MAGIC, size_limit, false)
    }

    /// Mounted tmpfs charges allocated blocks, including KEEP_SIZE
    /// reservations. Sparse holes consume no quota. The byte-limited
    /// constructor remains available to kernel-internal filesystems.
    pub fn new_with_block_limit(bytes: u64) -> (Filesystem, Arc<Self>) {
        Self::new_named_with_handle("tmpfs", TMPFS_MAGIC, Some(bytes), true)
    }

    fn new_named_with_handle(
        name: &'static str,
        fs_type: u32,
        size_limit: Option<u64>,
        block_quota: bool,
    ) -> (Filesystem, Arc<Self>) {
        let handle = Arc::new_cyclic(|this| Self {
            self_ref: this.clone(),
            name,
            fs_type,
            size_limit,
            block_quota,
            used_bytes: AtomicU64::new(0),
            inodes: RawSpinLock::new(Slab::new()),
            root: RawSpinLock::new(None),
            mount_lease: RawSpinLock::new(Weak::new()),
            topology: RawSpinLock::new(()),
        });
        let root_ino = Inode::new(
            &handle,
            None,
            NodeType::Directory,
            NodePermission::from_bits_truncate(0o755),
            0,
            0,
            0,
        );
        let root = DirEntry::new_dir(
            |this| DirNode::new(MemoryNode::new(handle.clone(), root_ino, Some(this))),
            Reference::root(),
        );
        *handle.root.lock_irqsave() = Some(root.downgrade());
        (Filesystem::new(handle.clone()), handle)
    }

    fn get(&self, ino: u64) -> Arc<Inode> {
        self.inodes.lock_irqsave()[ino as usize - 1].clone()
    }

    fn resize_usage(&self, old_len: u64, new_len: u64) -> VfsResult<()> {
        if new_len <= old_len {
            self.used_bytes
                .fetch_sub(old_len - new_len, AtomicOrdering::AcqRel);
            return Ok(());
        }

        let growth = new_len - old_len;
        let mut used = self.used_bytes.load(AtomicOrdering::Acquire);
        loop {
            let new_used = used.checked_add(growth).ok_or(VfsError::StorageFull)?;
            if self.size_limit.is_some_and(|limit| new_used > limit) {
                return Err(VfsError::StorageFull);
            }
            match self.used_bytes.compare_exchange_weak(
                used,
                new_used,
                AtomicOrdering::AcqRel,
                AtomicOrdering::Acquire,
            ) {
                Ok(_) => return Ok(()),
                Err(observed) => used = observed,
            }
        }
    }

    /// Creates an anonymous (unlinked) regular file inode within this tmpfs.
    ///
    /// The returned entry is not inserted into any directory, so it has no
    /// path-based lookup and is kept alive solely by the returned handle(s).
    pub fn create_anonymous_file(
        self: &Arc<Self>,
        name: &str,
        perm: NodePermission,
        uid: u32,
        gid: u32,
    ) -> DirEntry {
        let inode = Inode::new(self, None, NodeType::RegularFile, perm, uid, gid, 0);
        DirEntry::new_file(
            FileNode::new(MemoryNode::new(self.clone(), inode, None)),
            NodeType::RegularFile,
            Reference::new(None, name.to_owned()),
        )
    }
}

impl FilesystemOps for MemoryFs {
    fn create_tmpfile(&self, mode: NodePermission, uid: u32, gid: u32) -> VfsResult<DirEntry> {
        let fs = self.self_ref.upgrade().ok_or(VfsError::BadState)?;
        Ok(fs.create_anonymous_file("#tmpfile", mode, uid, gid))
    }

    fn mount_lease(&self) -> Option<Arc<dyn FilesystemMountLease>> {
        let mut installed = self.mount_lease.lock_irqsave();
        if let Some(lease) = installed.upgrade() {
            return Some(lease);
        }
        let lease = Arc::new(MemoryMountLease {
            filesystem: self.self_ref.upgrade().expect("live memory filesystem"),
        });
        *installed = Arc::downgrade(&lease);
        Some(lease)
    }

    fn name(&self) -> &str {
        self.name
    }

    fn root_dir(&self) -> DirEntry {
        let mut installed = self.root.lock_irqsave();
        if let Some(root) = installed.as_ref().and_then(WeakDirEntry::upgrade) {
            return root;
        }
        let owner = self.self_ref.upgrade().expect("live memory filesystem");
        let inode = self.get(1);
        let root = DirEntry::new_dir(
            |this| DirNode::new(MemoryNode::new(owner, inode, Some(this))),
            Reference::root(),
        );
        *installed = Some(root.downgrade());
        root
    }

    fn stat(&self) -> VfsResult<StatFs> {
        // Override dummy_stat_fs (which reports 50 KiB total = 100 blocks * 512 B):
        // BookKeeper / RocksDB / many Java servers refuse to allocate ledger / SST
        // / WAL when File.getUsableSpace() < minUsableSizeForEntryLogCreation
        // (default 1 GiB), throwing NoWritableLedgerDirException from a critical
        // bookie thread that exits the JVM silently. Pulsar standalone died here.
        // Linux tmpfs reports total = total_RAM / 2 by default; we lack a proper
        // accounting layer, so advertise 4 GiB / 4 GiB free with realistic block
        // size, which is enough to unblock every Java server we've hit and remains
        // accurate when the guest VM has >= 2 GiB.
        let size_limit = self.size_limit.unwrap_or(DEFAULT_TMPFS_SIZE);
        let blocks = size_limit.div_ceil(STATFS_BLOCK_SIZE);
        let used_blocks = self
            .used_bytes
            .load(AtomicOrdering::Acquire)
            .div_ceil(STATFS_BLOCK_SIZE);
        Ok(StatFs {
            fs_type: self.fs_type,
            block_size: STATFS_BLOCK_SIZE as u32,
            blocks,
            blocks_free: blocks.saturating_sub(used_blocks),
            blocks_available: blocks.saturating_sub(used_blocks),
            file_count: 0,
            free_file_count: 1 << 16,
            name_length: axfs_ng_vfs::path::MAX_NAME_LEN as _,
            fragment_size: 4096,
            mount_flags: 0,
        })
    }
}

fn release_inode(fs: &MemoryFs, inode: &Arc<Inode>, nlink: u64) {
    let mut inodes = fs.inodes.lock_irqsave();
    let mut metadata = inode.metadata.lock_irqsave();
    metadata.nlink -= nlink;
    if metadata.nlink == 0 && Arc::strong_count(inode) == 2 {
        inodes.remove(metadata.inode as usize - 1);
    }
}

#[derive(Default)]
struct FileContent {
    length: AtomicU64,
    // Data lives in the page cache, which can also hold zero pages from
    // reads through holes. Keep allocation separate from cache residency.
    allocation: Mutex<Allocation>,
    charged: AtomicU64,
    symlink: Mutex<Option<String>>,
}

/// Non-overlapping runs of allocated pages, sorted by page number.
#[derive(Default)]
struct Allocation(Vec<core::ops::Range<u64>>);

impl Allocation {
    fn add(&mut self, start: u64, end: u64) -> VfsResult<()> {
        if start >= end {
            return Ok(());
        }
        let mut run = start / STATFS_BLOCK_SIZE..end.div_ceil(STATFS_BLOCK_SIZE);
        let i = self.0.partition_point(|r| r.end < run.start);
        let mut j = i;
        while j < self.0.len() && self.0[j].start <= run.end {
            run.start = run.start.min(self.0[j].start);
            run.end = run.end.max(self.0[j].end);
            j += 1;
        }
        if j == i {
            self.0.try_reserve(1).map_err(|_| VfsError::NoMemory)?;
            self.0.insert(i, run);
        } else {
            self.0[i] = run;
            self.0.drain(i + 1..j);
        }
        Ok(())
    }

    fn remove(&mut self, start: u64, end: u64) -> VfsResult<()> {
        if start >= end {
            return Ok(());
        }
        let mut i = self.0.partition_point(|r| r.end <= start);
        while i < self.0.len() && self.0[i].start < end {
            let run = self.0[i].clone();
            if run.start < start && run.end > end {
                self.0.try_reserve(1).map_err(|_| VfsError::NoMemory)?;
                self.0[i].end = start;
                self.0.insert(i + 1, end..run.end);
                break;
            } else if run.start < start {
                self.0[i].end = start;
                i += 1;
            } else if run.end > end {
                self.0[i].start = end;
                break;
            } else {
                self.0.remove(i);
            }
        }
        Ok(())
    }

    fn blocks(&self) -> u64 {
        self.0.iter().map(|r| r.end - r.start).sum::<u64>() * (STATFS_BLOCK_SIZE / 512)
    }

    // tmpfs charges the logical length, plus reservations beyond EOF.
    fn beyond_eof(&self, length: u64) -> u64 {
        let eof = length.div_ceil(STATFS_BLOCK_SIZE);
        self.0
            .iter()
            .rev()
            .take_while(|r| r.end > eof)
            .map(|r| r.end - r.start.max(eof))
            .sum::<u64>()
            * STATFS_BLOCK_SIZE
    }

    fn seek(&self, offset: u64, length: u64, data: bool) -> Option<u64> {
        if offset >= length {
            return None;
        }
        let page = offset / STATFS_BLOCK_SIZE;
        let i = self.0.partition_point(|r| r.end <= page);
        match self.0.get(i) {
            Some(run) if run.contains(&page) => Some(if data {
                offset
            } else {
                (run.end * STATFS_BLOCK_SIZE).min(length)
            }),
            Some(run) if data => {
                let next = run.start * STATFS_BLOCK_SIZE;
                (next < length).then_some(next)
            }
            _ => (!data).then_some(offset),
        }
    }
}

struct DirContent {
    // VFS dentry-cache operations call tmpfs directory ops while holding
    // RawSpinLock guards, so this per-directory map must not use a blocking
    // mutex.
    entries: RawSpinLock<HashMap<FileName, InodeRef>>,
    next_cookie: AtomicU64,
}

impl Default for DirContent {
    fn default() -> Self {
        Self {
            entries: RawSpinLock::new(HashMap::new()),
            next_cookie: AtomicU64::new(3),
        }
    }
}

enum NodeContent {
    File(FileContent),
    Dir(DirContent),
}

struct Inode {
    fs: Weak<MemoryFs>,
    ino: u64,
    metadata: RawSpinLock<Metadata>,
    attributes: core::sync::atomic::AtomicU32,
    content: NodeContent,
    // Page-cache and other inode state must survive dentry eviction and hard links.
    user_data: axfs_ng_vfs::RawSpinLock<TypeMap>,
    // Extended attributes belong to the inode so hard links observe the same
    // values. Syscall xattr paths are sleepable and never hold a directory
    // entries guard while acquiring this lock.
    xattrs: Mutex<BTreeMap<Vec<u8>, Vec<u8>>>,
}

impl Inode {
    pub fn new(
        fs: &Arc<MemoryFs>,
        parent: Option<u64>,
        node_type: NodeType,
        permission: NodePermission,
        uid: u32,
        gid: u32,
        dir_entries_subclass: u32,
    ) -> Arc<Inode> {
        let mut inodes = fs.inodes.lock_irqsave();
        let entry = inodes.vacant_entry();
        let ino = entry.key() as u64 + 1;
        let now = crate::os::wall_time();
        let metadata = Metadata {
            device: 0,
            inode: ino,
            nlink: 0,
            mode: permission,
            node_type,
            uid,
            gid,
            size: 0,
            // Linux's tmpfs reports PAGE_SIZE so userspace sees a nonzero
            // st_blksize; several libcs rely on this being > 0.
            block_size: 4096,
            blocks: 0,
            rdev: DeviceId::default(),
            atime: now,
            mtime: now,
            ctime: now,
        };
        let content = match node_type {
            NodeType::Directory => NodeContent::Dir(DirContent::default()),
            _ => NodeContent::File(FileContent::default()),
        };
        let result = Arc::new(Self {
            fs: Arc::downgrade(fs),
            ino,
            metadata: RawSpinLock::new(metadata),
            attributes: core::sync::atomic::AtomicU32::new(0),
            content,
            user_data: axfs_ng_vfs::RawSpinLock::new(TypeMap::new()),
            xattrs: Mutex::new(BTreeMap::new()),
        });
        entry.insert(result.clone());
        drop(inodes);
        if let NodeContent::Dir(dir) = &result.content {
            let mut entries = dir.entries.lock_irqsave_nested(dir_entries_subclass);
            entries.insert(".".into(), InodeRef::new(fs, ino, NodeType::Directory, 1));
            entries.insert(
                "..".into(),
                InodeRef::new(fs, parent.unwrap_or(ino), NodeType::Directory, 2),
            );
        }
        result
    }

    fn as_file(&self) -> VfsResult<&FileContent> {
        match self.content {
            NodeContent::File(ref content) => Ok(content),
            _ => Err(VfsError::IsADirectory),
        }
    }

    fn as_dir(&self) -> VfsResult<&DirContent> {
        match self.content {
            NodeContent::Dir(ref content) => Ok(content),
            _ => Err(VfsError::NotADirectory),
        }
    }
}

impl Drop for Inode {
    fn drop(&mut self) {
        let NodeContent::File(content) = &self.content else {
            return;
        };
        let Some(fs) = self.fs.upgrade() else {
            return;
        };
        let charged = content.charged.load(AtomicOrdering::Acquire);
        fs.used_bytes.fetch_sub(charged, AtomicOrdering::AcqRel);
    }
}

fn xattr_not_found() -> VfsError {
    VfsError::DataMissing
}

impl XattrOps for Inode {
    fn get_xattr(&self, name: &[u8]) -> VfsResult<Vec<u8>> {
        self.xattrs
            .lock()
            .get(name)
            .cloned()
            .ok_or_else(xattr_not_found)
    }

    fn list_xattrs(&self) -> VfsResult<Vec<Vec<u8>>> {
        Ok(self.xattrs.lock().keys().cloned().collect())
    }

    fn set_xattr(&self, name: &[u8], value: &[u8], mode: XattrSetMode) -> VfsResult<()> {
        if name.is_empty() {
            return Err(VfsError::InvalidInput);
        }

        let mut xattrs = self.xattrs.lock();
        let exists = xattrs.contains_key(name);
        match mode {
            XattrSetMode::Create if exists => return Err(VfsError::AlreadyExists),
            XattrSetMode::Replace if !exists => return Err(xattr_not_found()),
            XattrSetMode::Upsert | XattrSetMode::Create | XattrSetMode::Replace => {}
        }
        xattrs.insert(name.to_vec(), value.to_vec());
        Ok(())
    }

    fn remove_xattr(&self, name: &[u8]) -> VfsResult<()> {
        self.xattrs
            .lock()
            .remove(name)
            .map(|_| ())
            .ok_or_else(xattr_not_found)
    }
}

struct InodeRef {
    // MemoryFs owns the inode table, including this directory entry.
    // A strong back-reference (even just ".") would keep every linked
    // file and its tmpfs pages alive after the final unmount.
    fs: Weak<MemoryFs>,
    ino: u64,
    node_type: NodeType,
    cookie: u64,
}

impl InodeRef {
    pub fn new(fs: &Arc<MemoryFs>, ino: u64, node_type: NodeType, cookie: u64) -> Self {
        fs.get(ino).metadata.lock_irqsave().nlink += 1;
        Self {
            fs: Arc::downgrade(fs),
            ino,
            node_type,
            cookie,
        }
    }

    fn metadata_for_readdir(&self) -> (u64, NodeType) {
        (self.ino, self.node_type)
    }
}

impl Drop for InodeRef {
    fn drop(&mut self) {
        // During filesystem destruction the entire slab is being dropped.
        // Only live filesystems need link accounting and inode removal.
        if let Some(fs) = self.fs.upgrade() {
            release_inode(&fs, &fs.get(self.ino), 1);
        }
    }
}

struct MemoryNode {
    fs: Arc<MemoryFs>,
    inode: Arc<Inode>,
    this: Option<WeakDirEntry>,
}

impl MemoryNode {
    pub fn new(fs: Arc<MemoryFs>, inode: Arc<Inode>, this: Option<WeakDirEntry>) -> Arc<Self> {
        Arc::new(Self { fs, inode, this })
    }

    fn new_entry(&self, name: &str, node_type: NodeType, inode: Arc<Inode>) -> VfsResult<DirEntry> {
        let fs = self.fs.clone();
        let reference = Reference::new(
            self.this.as_ref().and_then(WeakDirEntry::upgrade),
            name.to_owned(),
        );
        Ok(if node_type == NodeType::Directory {
            DirEntry::new_dir(
                |this| DirNode::new(MemoryNode::new(fs, inode, Some(this))),
                reference,
            )
        } else {
            DirEntry::new_file(
                FileNode::new(MemoryNode::new(fs, inode, None)),
                node_type,
                reference,
            )
        })
    }

    // A live tmpfs directory always has "." and "..". Clear both under
    // the same lock as the emptiness check so a concurrent create either
    // makes rmdir fail or sees a dead directory.
    fn detach_empty(inode: &Inode) -> VfsResult<()> {
        let mut children = inode
            .as_dir()?
            .entries
            .lock_irqsave_nested(TMPFS_CHILD_DIR_ENTRIES_SUBCLASS);
        if children.len() > 2 {
            return Err(VfsError::DirectoryNotEmpty);
        }
        children.clear();
        Ok(())
    }

    // Under topology, recheck the real ancestry, including moves made
    // between the VFS path walk and the start of the rename.
    fn check_move(&self, name: &str, parent: &Self) -> VfsResult<()> {
        let child = {
            let entries = self.inode.as_dir()?.entries.lock_irqsave();
            match entries.get(name) {
                Some(entry) if entry.node_type == NodeType::Directory => entry.ino,
                _ => return Ok(()),
            }
        };
        let mut dir = parent.inode.clone();
        loop {
            if dir.ino == child {
                return Err(VfsError::InvalidInput);
            }
            let next = dir
                .as_dir()?
                .entries
                .lock_irqsave()
                .get("..")
                .ok_or(VfsError::NotFound)?
                .ino;
            if next == dir.ino {
                return Ok(());
            }
            dir = self.fs.get(next);
        }
    }

    fn reparent(&self, entry: &InodeRef) {
        if entry.node_type == NodeType::Directory {
            let inode = self.fs.get(entry.ino);
            let NodeContent::Dir(dir) = &inode.content else {
                unreachable!()
            };
            let mut children = dir
                .entries
                .lock_irqsave_nested(TMPFS_CHILD_DIR_ENTRIES_SUBCLASS);
            // Moving ".." also moves its link charge between the parents.
            children.insert(
                "..".into(),
                InodeRef::new(&self.fs, self.inode.ino, NodeType::Directory, 2),
            );
        }
    }
}

impl NodeOps for MemoryNode {
    fn inode_attributes(&self) -> VfsResult<Option<axfs_ng_vfs::InodeAttributes>> {
        Ok(Some(axfs_ng_vfs::InodeAttributes::from_bits_truncate(
            self.inode.attributes.load(AtomicOrdering::Acquire),
        )))
    }

    fn set_inode_attributes(&self, attributes: axfs_ng_vfs::InodeAttributes) -> VfsResult<()> {
        self.inode
            .attributes
            .store(attributes.bits(), AtomicOrdering::Release);
        self.inode.metadata.lock_irqsave().ctime = crate::os::wall_time();
        Ok(())
    }

    fn inode_user_data(&self) -> Option<&axfs_ng_vfs::RawSpinLock<TypeMap>> {
        Some(&self.inode.user_data)
    }

    fn inode(&self) -> u64 {
        self.inode.ino
    }

    fn metadata(&self) -> VfsResult<Metadata> {
        let mut metadata = self.inode.metadata.lock_irqsave().clone();
        match &self.inode.content {
            NodeContent::File(content) => {
                metadata.size = content.length.load(AtomicOrdering::Acquire);
            }
            NodeContent::Dir(dir) => {
                metadata.size = dir.entries.lock_irqsave().len() as u64;
            }
        }
        Ok(metadata)
    }

    fn update_metadata(&self, update: MetadataUpdate) -> VfsResult<()> {
        let mut metadata = self.inode.metadata.lock_irqsave();
        if let Some(mode) = update.mode {
            metadata.mode = mode;
        }
        if let Some((uid, gid)) = update.owner {
            metadata.uid = uid;
            metadata.gid = gid;
        }
        if let Some(rdev) = update.rdev {
            metadata.rdev = rdev;
        }
        if let Some(atime) = update.atime {
            metadata.atime = atime;
        }
        if let Some(mtime) = update.mtime {
            metadata.mtime = mtime;
        }
        metadata.ctime = crate::os::wall_time();
        Ok(())
    }

    fn filesystem(&self) -> &dyn FilesystemOps {
        self.fs.as_ref()
    }

    fn sync(&self, _data_only: bool) -> VfsResult<()> {
        Ok(())
    }

    fn into_any(self: Arc<Self>) -> Arc<dyn Any + Send + Sync> {
        self
    }

    fn flags(&self) -> NodeFlags {
        NodeFlags::ALWAYS_CACHE
    }

    fn xattr_ops(&self) -> Option<&dyn XattrOps> {
        Some(self.inode.as_ref())
    }
}

impl FileNodeOps for MemoryNode {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> VfsResult<usize> {
        let file = self.inode.as_file()?;
        if let Some(symlink) = file.symlink.lock().as_ref() {
            assert_eq!(offset, 0);
            let len = buf.len().min(symlink.len());
            buf[..len].copy_from_slice(&symlink.as_bytes()[..len]);
            return Ok(len);
        }
        unreachable!("page cache should handle reading");
    }

    fn write_at(&self, _buf: &[u8], _offset: u64) -> VfsResult<usize> {
        unreachable!("page cache should handle writing");
    }

    fn append(&self, _buf: &[u8]) -> VfsResult<(usize, u64)> {
        unreachable!("page cache should handle writing");
    }

    fn set_len(&self, len: u64) -> VfsResult<()> {
        let file = self.inode.as_file()?;
        let mut allocation = file.allocation.lock();
        let old_len = file.length.load(AtomicOrdering::Acquire);
        let old_charge = file.charged.load(AtomicOrdering::Acquire);
        if len < old_len {
            allocation.remove(len.div_ceil(STATFS_BLOCK_SIZE), u64::MAX)?;
        }
        let charge = if self.fs.block_quota {
            allocation.blocks() * 512
        } else {
            len.checked_add(allocation.beyond_eof(len))
                .ok_or(VfsError::StorageFull)?
        };
        self.fs.resize_usage(old_charge, charge)?;
        file.charged.store(charge, AtomicOrdering::Release);
        file.length.store(len, AtomicOrdering::Release);
        if len != old_len {
            let now = crate::os::wall_time();
            let blocks = allocation.blocks();
            let mut metadata = self.inode.metadata.lock_irqsave();
            metadata.blocks = blocks;
            metadata.mtime = now;
            metadata.ctime = now;
        }
        Ok(())
    }

    fn extend_for_write(&self, offset: u64, end: u64) -> VfsResult<()> {
        // Commit the extent and size together once the cache has a frame.
        self.operate_range(
            offset,
            end - offset,
            FileRangeOperation::Allocate(PreallocationMode::ExtendSize),
        )
    }

    fn seek_region(&self, offset: u64, data: bool) -> VfsResult<Option<u64>> {
        let file = self.inode.as_file()?;
        let allocation = file.allocation.lock();
        Ok(allocation.seek(offset, file.length.load(AtomicOrdering::Acquire), data))
    }

    fn record_cached_write(&self, offset: u64, len: u64) -> VfsResult<()> {
        let file = self.inode.as_file()?;
        let mut allocation = file.allocation.lock();
        let end = offset
            .saturating_add(len)
            .min(file.length.load(AtomicOrdering::Acquire));
        if offset >= end {
            return Ok(());
        }
        if self.fs.block_quota {
            // Cached writes arrive page by page, including shared mmap
            // dirty faults in a previously punched page.
            let first = offset / STATFS_BLOCK_SIZE;
            let last = end.div_ceil(STATFS_BLOCK_SIZE);
            let index = allocation.0.partition_point(|r| r.end <= first);
            if !allocation
                .0
                .get(index)
                .is_some_and(|r| r.start <= first && r.end >= last)
            {
                let mut next = Allocation::default();
                next.0
                    .try_reserve(allocation.0.len() + 1)
                    .map_err(|_| VfsError::NoMemory)?;
                next.0.extend_from_slice(&allocation.0);
                next.add(offset, end)?;
                let charge = next.blocks() * 512;
                self.fs
                    .resize_usage(file.charged.load(AtomicOrdering::Acquire), charge)?;
                file.charged.store(charge, AtomicOrdering::Release);
                *allocation = next;
            }
        } else {
            allocation.add(offset, end)?;
        }
        let now = crate::os::wall_time();
        let blocks = allocation.blocks();
        let mut metadata = self.inode.metadata.lock_irqsave();
        metadata.blocks = blocks;
        metadata.mtime = now;
        metadata.ctime = now;
        Ok(())
    }

    fn operate_range(&self, offset: u64, len: u64, operation: FileRangeOperation) -> VfsResult<()> {
        let end = offset.checked_add(len).ok_or(VfsError::InvalidInput)?;
        let file = self.inode.as_file()?;
        let mut allocation = file.allocation.lock();
        let length = file.length.load(AtomicOrdering::Acquire);
        let old_charge = file.charged.load(AtomicOrdering::Acquire);
        // Prepare the replacement before changing quota or publishing size.
        let mut next = Allocation::default();
        next.0
            .try_reserve(allocation.0.len() + 1)
            .map_err(|_| VfsError::NoMemory)?;
        next.0.extend_from_slice(&allocation.0);
        let new_len = match operation {
            FileRangeOperation::Allocate(mode) | FileRangeOperation::ZeroRange(mode) => {
                next.add(offset, end)?;
                if mode == PreallocationMode::ExtendSize {
                    length.max(end)
                } else {
                    length
                }
            }
            FileRangeOperation::PunchHole => {
                next.remove(offset.div_ceil(STATFS_BLOCK_SIZE), end / STATFS_BLOCK_SIZE)?;
                length
            }
            FileRangeOperation::CollapseRange | FileRangeOperation::InsertRange => {
                return Err(VfsError::OperationNotSupported);
            }
        };
        let charge = if self.fs.block_quota {
            next.blocks() * 512
        } else {
            new_len
                .checked_add(next.beyond_eof(new_len))
                .ok_or(VfsError::StorageFull)?
        };
        self.fs.resize_usage(old_charge, charge)?;
        *allocation = next;
        file.charged.store(charge, AtomicOrdering::Release);
        file.length.store(new_len, AtomicOrdering::Release);
        let now = crate::os::wall_time();
        let blocks = allocation.blocks();
        let mut metadata = self.inode.metadata.lock_irqsave();
        metadata.blocks = blocks;
        metadata.mtime = now;
        metadata.ctime = now;
        Ok(())
    }
}
impl Pollable for MemoryNode {
    fn poll(&self) -> IoEvents {
        IoEvents::IN | IoEvents::OUT
    }

    unsafe fn register_shared(
        &self,
        _sink: &mut dyn axpoll::SharedRegistrationSink,
        _events: IoEvents,
    ) {
    }
}

impl DirNodeOps for MemoryNode {
    fn read_dir(&self, cursor: DirectoryCursor, sink: &mut dyn DirEntrySink) -> VfsResult<usize> {
        let offset = cursor.offset();
        let dir = self.inode.as_dir()?;
        let entries = loop {
            let entries = dir.entries.lock_irqsave();
            let count = entries
                .values()
                .filter(|entry| offset == 0 || entry.cookie >= offset)
                .count();
            drop(entries);

            let mut snapshot = Vec::new();
            snapshot
                .try_reserve(count)
                .map_err(|_| VfsError::NoMemory)?;

            let entries = dir.entries.lock_irqsave();
            if entries.is_empty() {
                return Err(VfsError::NotFound);
            }
            let live_count = entries
                .values()
                .filter(|entry| offset == 0 || entry.cookie >= offset)
                .count();
            if live_count > snapshot.capacity() {
                continue;
            }
            for (name, entry) in entries.iter() {
                if offset != 0 && entry.cookie < offset {
                    continue;
                }
                let (ino, node_type) = entry.metadata_for_readdir();
                snapshot.push((entry.cookie, name.0.clone(), ino, node_type));
            }
            snapshot.sort_by_key(|(cookie, ..)| *cookie);
            break snapshot;
        };

        let mut count = 0;
        for (cookie, name, ino, node_type) in entries {
            if !sink.accept(
                name.as_bytes(),
                ino,
                node_type,
                DirectoryCursor::new(cookie + 1),
            ) {
                return Ok(count);
            }
            count += 1;
        }
        Ok(count)
    }

    fn lookup(&self, name: &str) -> VfsResult<DirEntry> {
        let dir = self.inode.as_dir()?;
        let entries = dir.entries.lock_irqsave();

        let entry = entries.get(name).ok_or(VfsError::NotFound)?;
        let inode = self.fs.get(entry.ino);
        let node_type = inode.metadata.lock_irqsave().node_type;
        self.new_entry(name, node_type, inode)
    }

    fn create(
        &self,
        name: &str,
        node_type: NodeType,
        permission: NodePermission,
        uid: u32,
        gid: u32,
    ) -> VfsResult<DirEntry> {
        if node_type == NodeType::Symlink {
            return Err(VfsError::InvalidInput);
        }
        let dir = self.inode.as_dir()?;
        let mut entries = dir.entries.lock_irqsave();

        if entries.is_empty() {
            return Err(VfsError::NotFound);
        }
        if entries.contains_key(name) {
            return Err(VfsError::AlreadyExists);
        }
        let inode = Inode::new(
            &self.fs,
            Some(self.inode.ino),
            node_type,
            permission,
            uid,
            gid,
            TMPFS_NESTED_DIR_ENTRIES_SUBCLASS,
        );
        let cookie = dir.next_cookie.fetch_add(1, AtomicOrdering::Relaxed);
        entries.insert(
            name.into(),
            InodeRef::new(&self.fs, inode.ino, node_type, cookie),
        );
        self.new_entry(name, node_type, inode)
    }

    fn create_symlink(
        &self,
        name: &str,
        target: &str,
        permission: NodePermission,
        uid: u32,
        gid: u32,
    ) -> VfsResult<DirEntry> {
        let target = target.to_owned();
        let target_len = target.len() as u64;
        let dir = self.inode.as_dir()?;
        {
            let entries = dir.entries.lock_irqsave();
            if entries.contains_key(name) {
                return Err(VfsError::AlreadyExists);
            }
        }
        self.fs.resize_usage(0, target_len)?;
        let inode = Inode::new(
            &self.fs,
            Some(self.inode.ino),
            NodeType::Symlink,
            permission,
            uid,
            gid,
            TMPFS_NESTED_DIR_ENTRIES_SUBCLASS,
        );
        let NodeContent::File(file) = &inode.content else {
            self.fs
                .used_bytes
                .fetch_sub(target_len, AtomicOrdering::AcqRel);
            drop(self.fs.inodes.lock_irqsave().remove(inode.ino as usize - 1));
            return Err(VfsError::InvalidData);
        };
        file.length.store(target_len, AtomicOrdering::Release);
        file.charged.store(target_len, AtomicOrdering::Release);
        // The symlink payload uses a sleepable mutex. Initialize it before taking the
        // IRQ-safe directory lock so no blocking lock is acquired in atomic context.
        *file.symlink.lock() = Some(target);

        let entry = DirEntry::new_file(
            FileNode::new(MemoryNode::new(self.fs.clone(), inode.clone(), None)),
            NodeType::Symlink,
            Reference::new(
                self.this.as_ref().and_then(WeakDirEntry::upgrade),
                name.to_owned(),
            ),
        );
        let mut entries = dir.entries.lock_irqsave();
        if entries.is_empty() || entries.contains_key(name) {
            let err = if entries.is_empty() {
                VfsError::NotFound
            } else {
                VfsError::AlreadyExists
            };
            drop(entries);
            drop(entry);
            // Inode::drop returns this reservation exactly once.
            release_inode(&self.fs, &inode, 0);
            return Err(err);
        }
        let cookie = dir.next_cookie.fetch_add(1, AtomicOrdering::Relaxed);
        entries.insert(
            name.into(),
            InodeRef::new(&self.fs, inode.ino, NodeType::Symlink, cookie),
        );
        Ok(entry)
    }

    fn link(&self, name: &str, target: &DirEntry) -> VfsResult<DirEntry> {
        let dir = self.inode.as_dir()?;
        let mut entries = dir.entries.lock_irqsave();

        let target = target.downcast::<Self>()?;
        if matches!(target.inode.content, NodeContent::Dir(_)) {
            return Err(VfsError::OperationNotPermitted);
        }
        if !Arc::ptr_eq(&self.fs, &target.fs) {
            return Err(VfsError::CrossesDevices);
        }

        if entries.is_empty() {
            return Err(VfsError::NotFound);
        }
        if entries.contains_key(name) {
            return Err(VfsError::AlreadyExists);
        }
        let inode = target.inode.clone();
        let node_type = inode.metadata.lock_irqsave().node_type;
        let cookie = dir.next_cookie.fetch_add(1, AtomicOrdering::Relaxed);
        entries.insert(
            name.into(),
            InodeRef::new(&self.fs, inode.ino, node_type, cookie),
        );
        self.new_entry(name, node_type, inode)
    }

    fn unlink(&self, name: &str, is_dir: bool) -> VfsResult<()> {
        let dir = self.inode.as_dir()?;

        let _topology = is_dir.then(|| self.fs.topology.lock_irqsave());
        let mut entries = dir.entries.lock_irqsave();
        let entry = entries.get(name).ok_or(VfsError::NotFound)?;
        match (entry.node_type == NodeType::Directory, is_dir) {
            (true, false) => return Err(VfsError::IsADirectory),
            (false, true) => return Err(VfsError::NotADirectory),
            (true, true) => Self::detach_empty(&self.fs.get(entry.ino))?,
            _ => {}
        }
        entries.remove(name);
        Ok(())
    }

    fn rename(
        &self,
        src_name: &str,
        dst_dir: &DirNode,
        dst_name: &str,
        options: RenameOptions,
    ) -> VfsResult<()> {
        let target = dst_dir.downcast::<Self>()?;
        if !Arc::ptr_eq(&self.fs, &target.fs) {
            return Err(VfsError::CrossesDevices);
        }
        if options.whiteout() {
            return Err(VfsError::OperationNotSupported);
        }
        let src = self.inode.as_dir()?;
        let dst = target.inode.as_dir()?;
        let cross = !Arc::ptr_eq(&self.inode, &target.inode);
        let _topology = self.fs.topology.lock_irqsave();
        if cross {
            self.check_move(src_name, &target)?;
            if options.exchange() {
                target.check_move(dst_name, self)?;
            }
        }
        let mut from = src.entries.lock_irqsave();
        let mut to = cross.then(|| {
            dst.entries
                .lock_irqsave_nested(TMPFS_NESTED_DIR_ENTRIES_SUBCLASS)
        });
        let source = from.get(src_name).ok_or(VfsError::NotFound)?;
        let dest = to.as_deref().unwrap_or(&from);
        if dest.is_empty() {
            return Err(VfsError::NotFound);
        }
        if let Some(old) = dest.get(dst_name) {
            if options.no_replace() {
                return Err(VfsError::AlreadyExists);
            }
            if source.ino == old.ino {
                return Ok(());
            }
            if !options.exchange() {
                match (
                    source.node_type == NodeType::Directory,
                    old.node_type == NodeType::Directory,
                ) {
                    (true, false) => return Err(VfsError::NotADirectory),
                    (false, true) => return Err(VfsError::IsADirectory),
                    // The source parent cannot be empty and is already locked.
                    (true, true) if old.ino == self.inode.ino => {
                        return Err(VfsError::DirectoryNotEmpty);
                    }
                    (true, true) => Self::detach_empty(&self.fs.get(old.ino))?,
                    _ => {}
                }
            }
        } else if options.exchange() {
            return Err(VfsError::NotFound);
        }

        // Both maps stay locked through publication. Move the owned
        // references so an inode never transiently loses its last link.
        let (key, mut moved) = from.remove_entry(src_name).unwrap();
        let dest = to.as_deref_mut().unwrap_or(&mut from);
        if cross {
            target.reparent(&moved);
        }
        if options.exchange() {
            let other = dest.get_mut(dst_name).unwrap();
            if cross {
                self.reparent(other);
            }
            // Cookies belong to directory positions, not the inodes.
            core::mem::swap(&mut moved.cookie, &mut other.cookie);
            core::mem::swap(&mut moved, other);
            from.insert(key, moved);
        } else {
            if cross {
                moved.cookie = dst.next_cookie.fetch_add(1, AtomicOrdering::Relaxed);
            }
            dest.insert(dst_name.into(), moved);
        }
        Ok(())
    }
}

impl Drop for MemoryNode {
    fn drop(&mut self) {
        release_inode(&self.fs, &self.inode, 0);
    }
}

#[cfg(all(test, axtest))]
fn failed_symlink_capacity_reservation_does_not_publish_name_for_test() -> bool {
    let filesystem = MemoryFs::new_with_size_limit(3);
    let root = filesystem.root_dir();
    let Ok(directory) = root.as_dir() else {
        return false;
    };

    let capacity_failure_is_atomic =
        matches!(
            directory.create_symlink(
                "link",
                "four",
                NodePermission::from_bits_truncate(0o777),
                1000,
                1001,
            ),
            Err(VfsError::StorageFull)
        ) && matches!(directory.lookup("link"), Err(VfsError::NotFound));

    let filesystem = MemoryFs::new_with_size_limit(64);
    let root = filesystem.root_dir();
    let Ok(directory) = root.as_dir() else {
        return false;
    };
    let successful_create_is_readable = directory
        .create_symlink(
            "link",
            "target",
            NodePermission::from_bits_truncate(0o777),
            1000,
            1001,
        )
        .and_then(|entry| entry.read_link())
        .is_ok_and(|target| target == "target");

    capacity_failure_is_atomic && successful_create_is_readable
}

#[cfg(test)]
mod tests {
    #[test]
    fn linked_inodes_release_with_last_filesystem_owner() {
        use super::{Arc, FilesystemOps, MemoryFs, NodePermission, NodeType};

        let (filesystem, fs) = MemoryFs::new_with_block_limit(4096);
        let weak = Arc::downgrade(&fs);
        let lease = fs.mount_lease().unwrap();
        let root = filesystem.root_dir();
        let mode = NodePermission::from_bits_truncate(0o700);
        let dir = root
            .as_dir()
            .unwrap()
            .create("sub", NodeType::Directory, mode, 0, 0)
            .unwrap();
        let open = dir
            .as_dir()
            .unwrap()
            .create("data", NodeType::RegularFile, mode, 0, 0)
            .unwrap();
        drop(dir);
        drop(root);
        drop(filesystem);
        drop(fs);
        drop(lease);
        assert!(
            weak.upgrade().is_some(),
            "an open file must pin its filesystem"
        );
        drop(open);
        assert!(
            weak.upgrade().is_none(),
            "directory links must not pin a detached filesystem"
        );
    }

    #[test]
    fn renaming_populated_directories_releases_old_entries() {
        use super::{MemoryFs, NodePermission, NodeType, RenameOptions};

        for options in [RenameOptions::REPLACE, RenameOptions::EXCHANGE] {
            let fs = MemoryFs::new();
            let root = fs.root_dir();
            let parent = root.as_dir().unwrap();
            let mode = NodePermission::from_bits_truncate(0o700);
            let populated = |name: &str, child: &str| {
                let dir = parent
                    .create(name, NodeType::Directory, mode, 0, 0)
                    .unwrap();
                dir.as_dir()
                    .unwrap()
                    .create(child, NodeType::RegularFile, mode, 0, 0)
                    .unwrap();
                dir.downgrade()
            };
            let source = populated("a", "first");
            let target = options.exchange().then(|| populated("b", "second"));
            parent
                .rename_with_options("a", parent, "b", options)
                .unwrap();
            assert!(source.upgrade().is_none());
            assert!(
                parent
                    .lookup("b")
                    .unwrap()
                    .as_dir()
                    .unwrap()
                    .lookup("first")
                    .is_ok()
            );
            if let Some(old) = target {
                assert!(old.upgrade().is_none());
                assert!(
                    parent
                        .lookup("a")
                        .unwrap()
                        .as_dir()
                        .unwrap()
                        .lookup("second")
                        .is_ok()
                );
            }
            parent.clear_cached_entries();
        }
    }

    #[test]
    fn sparse_ranges_merge_split_and_preserve_eof() {
        let mut extents = super::Allocation::default();
        extents.add(8192, 12288).unwrap();
        extents.add(0, 1024).unwrap();
        assert_eq!(extents.seek(1024, 10240, false), Some(4096));
        assert_eq!(extents.seek(4096, 10240, true), Some(8192));
        assert_eq!(extents.seek(10240, 10240, true), None);
        assert_eq!(extents.seek(8192, 10240, false), Some(10240));
        assert_eq!(extents.beyond_eof(1024), 4096);
        extents.add(4096, 8192).unwrap();
        assert_eq!(extents.0.len(), 1);
        extents.remove(1, 2).unwrap();
        assert_eq!(extents.blocks(), 16);
        extents.remove(1, u64::MAX).unwrap();
        assert_eq!(extents.seek(4096, 8192, true), None);
        assert_eq!(extents.blocks(), 8);
    }

    #[cfg(all(test, axtest))]
    #[axtest::axtest]
    fn failed_symlink_capacity_reservation_does_not_publish_name() {
        assert!(super::failed_symlink_capacity_reservation_does_not_publish_name_for_test());
    }
}
