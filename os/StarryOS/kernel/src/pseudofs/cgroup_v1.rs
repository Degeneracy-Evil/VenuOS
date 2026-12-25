//! Legacy cgroup hierarchies. Thread membership is independent of the
//! unified hierarchy. Only the pids controller implements limits here.
use alloc::{
    collections::{BTreeMap, BTreeSet},
    format,
    string::{String, ToString},
    sync::{Arc, Weak},
    vec::Vec,
};
use core::{
    any::Any,
    fmt::Write,
    sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    time::Duration,
};

use axfs_ng_vfs::{
    DirEntry, DirEntrySink, DirNode, DirNodeOps, DirectoryCursor, FileNode, FileNodeOps,
    Filesystem, FilesystemOps, Location, Metadata, MetadataUpdate, NodeFlags, NodeOps,
    NodePermission, NodeType, Reference, RenameOptions, StatFs, VfsError, VfsResult, WeakDirEntry,
    XattrOps, XattrSetMode,
    path::{DOT, DOTDOT},
};
use axpoll::{IoEvents, Pollable};

use crate::{
    StarryError, StarryResult,
    sync::RawSpinLock,
    task::{self, PidView, Thread, TidNumber},
};

const CGROUP_SUPER_MAGIC: u32 = 0x27e0eb;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
// Keep the normal (v2-only) fork and exit paths free of v1 locks.
static ACTIVE_HIERARCHIES: AtomicUsize = AtomicUsize::new(0);
static HIERARCHIES: RawSpinLock<Vec<Weak<Hierarchy>>> = RawSpinLock::new(Vec::new());

fn namespace() -> u64 {
    thread_namespace(task::current_user_task().as_thread())
}

fn thread_namespace(thread: &Thread) -> u64 {
    let ns = thread.proc_data.namespace_snapshot();
    let id = ns.cgroup_ns.lock_irqsave().id();
    id
}

struct Hierarchy {
    id: u64,
    ns: u64,
    controllers: Vec<String>,
    root: Arc<Group>,
    groups: AtomicUsize,
}

impl Drop for Hierarchy {
    fn drop(&mut self) {
        ACTIVE_HIERARCHIES.fetch_sub(1, Ordering::Release);
    }
}

fn hierarchies(ns: u64) -> Vec<Arc<Hierarchy>> {
    HIERARCHIES
        .lock_irqsave()
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|h| h.ns == ns)
        .collect()
}

pub(crate) fn mount(options: &str) -> VfsResult<Filesystem> {
    let mut controllers = Vec::new();
    let mut named = false;
    let mut none = false;
    let mut xattr = false;
    let mut all = false;
    let available = crate::cgroup::root().available_controllers();
    for option in options.split(',') {
        match option {
            "" => (),
            "xattr" => xattr = true,
            "none" => none = true,
            "all" => all = true,
            name if name.starts_with("name=") => {
                let value = &name[5..];
                if named
                    || value.is_empty()
                    || value.len() >= 64
                    || !value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                {
                    return Err(VfsError::InvalidInput);
                }
                named = true;
                controllers.push(name.to_string());
            }
            name if available.contains(&name) => controllers.push(name.to_string()),
            _ => return Err(VfsError::InvalidInput),
        }
    }
    if (none && (!named || controllers.len() != 1 || all))
        || (all && controllers.len() > named as usize)
    {
        return Err(VfsError::InvalidInput);
    }
    if all || controllers.is_empty() {
        controllers.extend(available.iter().map(|s| s.to_string()));
    }
    controllers.sort();
    controllers.dedup();
    let ns = namespace();
    let mut registry = HIERARCHIES.lock_irqsave();
    registry.retain(|h| h.strong_count() != 0);
    for h in registry
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|h| h.ns == ns)
    {
        if controllers == h.controllers {
            return Ok(MountView::filesystem(h, xattr));
        }
        if controllers.iter().any(|c| h.controllers.contains(c)) {
            return Err(VfsError::ResourceBusy);
        }
    }
    let h = Arc::new(Hierarchy {
        ns,
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        controllers,
        root: Group::root(),
        groups: AtomicUsize::new(1),
    });
    ACTIVE_HIERARCHIES.fetch_add(1, Ordering::Release);
    registry.push(Arc::downgrade(&h));
    drop(registry);
    Ok(MountView::filesystem(h, xattr))
}

pub(crate) fn controller_info(name: &str) -> Option<(u64, usize)> {
    hierarchies(namespace())
        .into_iter()
        .find(|h| h.controllers.iter().any(|s| s == name))
        .map(|h| (h.id, h.groups.load(Ordering::Relaxed)))
}

pub(crate) fn append_options(root: &Location, options: &mut String) {
    if let Ok(node) = root.entry().downcast::<Entry>() {
        for c in &node.fs.hierarchy.controllers {
            options.push(',');
            options.push_str(c);
        }
        if node.fs.xattr {
            options.push_str(",xattr");
        }
    }
}

pub(crate) fn membership_text(thread: &Thread) -> String {
    let mut text = String::new();
    for fs in hierarchies(namespace()) {
        let group = thread.legacy_groups.group(&fs);
        let _ = writeln!(
            text,
            "{}:{}:{}",
            fs.id,
            fs.controllers.join(","),
            group.path()
        );
    }
    text
}

// A second mount of the same controller set sees the same groups and
// charges. Its xattr option must not change access through the first mount.
struct MountView {
    hierarchy: Arc<Hierarchy>,
    xattr: bool,
    this: Weak<Self>,
}

impl MountView {
    fn filesystem(hierarchy: Arc<Hierarchy>, xattr: bool) -> Filesystem {
        Filesystem::new(Arc::new_cyclic(|this| Self {
            hierarchy,
            xattr,
            this: this.clone(),
        }))
    }
}

impl FilesystemOps for MountView {
    fn name(&self) -> &str {
        "cgroup"
    }
    fn root_dir(&self) -> DirEntry {
        Entry::directory(
            self.this.upgrade().unwrap(),
            self.hierarchy.root.clone(),
            Reference::root(),
        )
    }
    fn stat(&self) -> VfsResult<StatFs> {
        Ok(super::dummy_stat_fs(CGROUP_SUPER_MAGIC))
    }
}

struct Group {
    name: RawSpinLock<String>,
    parent: Option<Weak<Group>>,
    children: RawSpinLock<BTreeMap<String, Arc<Group>>>,
    online: AtomicBool,
    count: AtomicUsize,
    limit: AtomicUsize,
    notify: AtomicBool,
    clone_children: AtomicBool,
    metadata: RawSpinLock<BTreeMap<&'static str, MetadataUpdate>>,
    attrs: RawSpinLock<BTreeMap<(&'static str, Vec<u8>), Vec<u8>>>,
    owner: (u32, u32),
    mode: NodePermission,
    ino: u64,
}

impl Group {
    fn root() -> Arc<Self> {
        Self::new(None, "", (0, 0), NodePermission::from_bits_truncate(0o755))
    }

    fn new(
        parent: Option<&Arc<Self>>,
        name: &str,
        owner: (u32, u32),
        mode: NodePermission,
    ) -> Arc<Self> {
        Arc::new(Self {
            name: RawSpinLock::new(name.to_string()),
            parent: parent.map(Arc::downgrade),
            owner,
            mode,
            ino: NEXT_ID.fetch_add(1, Ordering::Relaxed) * 16,
            online: AtomicBool::new(true),
            limit: AtomicUsize::new(usize::MAX),
            count: AtomicUsize::new(0),
            notify: AtomicBool::new(parent.is_some_and(|p| p.notify.load(Ordering::Relaxed))),
            clone_children: AtomicBool::new(
                parent.is_some_and(|p| p.clone_children.load(Ordering::Relaxed)),
            ),
            children: RawSpinLock::new(BTreeMap::new()),
            metadata: RawSpinLock::new(BTreeMap::new()),
            attrs: RawSpinLock::new(BTreeMap::new()),
        })
    }

    // v1 permits renaming a group within its parent. Resolve names at
    // read time so a rename is visible to members of the whole subtree.
    fn path(self: &Arc<Self>) -> String {
        let mut names = Vec::new();
        for node in self.lineage().take_while(|n| n.parent.is_some()) {
            names.push(node.name.lock_irqsave().clone());
        }
        names.reverse();
        format!("/{}", names.join("/"))
    }

    fn lineage(self: &Arc<Self>) -> impl Iterator<Item = Arc<Self>> {
        core::iter::successors(Some(self.clone()), |g| g.parent.as_ref()?.upgrade())
    }
}

// Non-root memberships hold the hierarchy alive. A failed clone drops all
// provisional charges with the unpublished thread, including ancestor counts.
struct Placement {
    fs: Arc<Hierarchy>,
    group: Arc<Group>,
}
impl Placement {
    fn charge(fs: &Arc<Hierarchy>, group: &Arc<Group>, fork: bool) -> StarryResult<Self> {
        for (level, g) in group.lineage().enumerate() {
            if g.count
                .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |n| {
                    (!fork || n < g.limit.load(Ordering::Acquire)).then_some(n + 1)
                })
                .is_err()
            {
                for prev in group.lineage().take(level) {
                    prev.count.fetch_sub(1, Ordering::Release);
                }
                return Err(StarryError::WouldBlock);
            }
        }
        Ok(Self {
            fs: fs.clone(),
            group: group.clone(),
        })
    }
}
impl Drop for Placement {
    fn drop(&mut self) {
        for g in self.group.lineage() {
            g.count.fetch_sub(1, Ordering::Release);
        }
    }
}

pub(crate) struct Memberships(RawSpinLock<Vec<Placement>>);
impl Default for Memberships {
    fn default() -> Self {
        Self(RawSpinLock::new(Vec::new()))
    }
}
impl Memberships {
    // Reserve before copying the address space or file table. Dropping
    // this value unwinds earlier charges if another hierarchy rejects fork.
    pub(crate) fn fork(&self) -> StarryResult<Self> {
        let mut child = Self::default();
        if ACTIVE_HIERARCHIES.load(Ordering::Acquire) != 0 {
            for entry in self.0.lock_irqsave().iter() {
                child
                    .0
                    .get_mut()
                    .push(Placement::charge(&entry.fs, &entry.group, true)?);
            }
        }
        Ok(child)
    }
    pub(crate) fn clear(&self) {
        if ACTIVE_HIERARCHIES.load(Ordering::Acquire) == 0 {
            return;
        }
        let old = core::mem::take(&mut *self.0.lock_irqsave());
        drop(old);
    }
    fn group(&self, fs: &Arc<Hierarchy>) -> Arc<Group> {
        self.0
            .lock_irqsave()
            .iter()
            .find(|e| Arc::ptr_eq(&e.fs, fs))
            .map_or_else(|| fs.root.clone(), |e| e.group.clone())
    }
}

const FILES: [&str; 8] = [
    "tasks",
    "cgroup.procs",
    "notify_on_release",
    "cgroup.clone_children",
    "release_agent",
    "pids.current",
    "pids.max",
    "cgroup.sane_behavior",
];
struct Entry {
    fs: Arc<MountView>,
    group: Arc<Group>,
    dir: Option<WeakDirEntry>,
    file: &'static str,
}
impl Entry {
    fn directory(fs: Arc<MountView>, group: Arc<Group>, reference: Reference) -> DirEntry {
        DirEntry::new_dir(
            |dir| {
                DirNode::new(Arc::new(Self {
                    fs,
                    group,
                    dir: Some(dir),
                    file: "",
                }))
            },
            reference,
        )
    }

    fn files(&self) -> impl Iterator<Item = &'static str> + '_ {
        FILES.into_iter().filter(|f| match *f {
            "release_agent" | "cgroup.sane_behavior" => self.group.parent.is_none(),
            "pids.current" | "pids.max" => {
                self.group.parent.is_some()
                    && self.fs.hierarchy.controllers.iter().any(|c| c == "pids")
            }
            _ => true,
        })
    }
    fn me(&self) -> VfsResult<DirEntry> {
        self.dir
            .as_ref()
            .and_then(WeakDirEntry::upgrade)
            .ok_or(VfsError::NotFound)
    }
    fn ensure_online(&self) -> VfsResult<()> {
        if self.group.online.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(VfsError::NotFound)
        }
    }
    fn members(&self) -> String {
        let current = task::current_user_task();
        let view = PidView::new(current.as_thread().active_pid_namespace());
        let mut ids = BTreeSet::new();
        for handle in task::tasks() {
            let thread = handle.as_thread();
            if thread.signal().is_exiting()
                || thread_namespace(thread) != self.fs.hierarchy.ns
                || !Arc::ptr_eq(&thread.legacy_groups.group(&self.fs.hierarchy), &self.group)
            {
                continue;
            }
            let id = if self.file == "tasks" {
                thread.pid_identity()
            } else {
                thread.proc_data.identity()
            };
            if let Some(pid) = view.visible_number(&id) {
                ids.insert(pid.get());
            }
        }
        let mut text = String::new();
        for pid in ids {
            let _ = writeln!(text, "{pid}");
        }
        text
    }

    fn migrate(&self, pid: u32) -> StarryResult<()> {
        let current = task::current_user_task();
        if !current.as_thread().cred().has_cap_sys_admin() || namespace() != self.fs.hierarchy.ns {
            return Err(StarryError::PermissionDenied);
        }
        let target = if pid == 0 {
            current
        } else {
            task::get_user_task_by_number(TidNumber::try_from(pid)?)?
        };
        if thread_namespace(target.as_thread()) != self.fs.hierarchy.ns {
            return Err(StarryError::PermissionDenied);
        }
        let targets = if self.file == "tasks" {
            alloc::vec![target]
        } else {
            task::tasks()
                .into_iter()
                .filter(|t| Arc::ptr_eq(&t.as_thread().proc_data, &target.as_thread().proc_data))
                .collect()
        };
        let _guard = self.group.children.lock_irqsave();
        self.ensure_online()?;
        for handle in targets {
            let thread = handle.as_thread();
            let mut entries = thread.legacy_groups.0.lock_irqsave();
            if thread.signal().is_exiting() {
                continue;
            }
            let idx = entries
                .iter()
                .position(|p| Arc::ptr_eq(&p.fs, &self.fs.hierarchy));
            if self.group.parent.is_some() {
                // Charge before releasing the previous placement. Ancestor
                // limits must never see a transient vacancy during migration.
                let new = Placement::charge(&self.fs.hierarchy, &self.group, false)?;
                if let Some(idx) = idx {
                    entries[idx] = new;
                } else {
                    entries.push(new);
                }
            } else if let Some(idx) = idx {
                entries.swap_remove(idx);
            }
        }
        Ok(())
    }

    fn content(&self) -> VfsResult<String> {
        self.ensure_online()?;
        let g = &self.group;
        Ok(match self.file {
            "tasks" | "cgroup.procs" => self.members(),
            "notify_on_release" => format!("{}\n", g.notify.load(Ordering::Relaxed) as u8),
            "cgroup.clone_children" => {
                format!("{}\n", g.clone_children.load(Ordering::Relaxed) as u8)
            }
            "cgroup.sane_behavior" => "0\n".into(),
            "release_agent" => "\n".into(),
            "pids.current" => format!("{}\n", g.count.load(Ordering::Acquire)),
            "pids.max" => match g.limit.load(Ordering::Acquire) {
                usize::MAX => "max\n".into(),
                n => format!("{n}\n"),
            },
            _ => return Err(VfsError::InvalidInput),
        })
    }
}

impl NodeOps for Entry {
    fn inode(&self) -> u64 {
        self.group.ino
            + FILES
                .iter()
                .position(|n| *n == self.file)
                .map_or(0, |n| n as u64 + 1)
    }
    fn metadata(&self) -> VfsResult<Metadata> {
        let dir = self.dir.is_some();
        let mode = match self.file {
            "" => self.group.mode,
            "release_agent" | "cgroup.sane_behavior" | "pids.current" => {
                NodePermission::from_bits_truncate(0o444)
            }
            _ => NodePermission::from_bits_truncate(0o644),
        };
        let update = self
            .group
            .metadata
            .lock_irqsave()
            .get(self.file)
            .cloned()
            .unwrap_or_default();
        let (uid, gid) = update.owner.unwrap_or(self.group.owner);
        Ok(Metadata {
            inode: self.inode(),
            device: 0,
            nlink: if dir { 2 } else { 1 },
            mode: update.mode.unwrap_or(mode),
            node_type: if dir {
                NodeType::Directory
            } else {
                NodeType::RegularFile
            },
            uid,
            gid,
            size: 0,
            blocks: 0,
            block_size: 4096,
            rdev: Default::default(),
            ctime: Duration::ZERO,
            atime: update.atime.unwrap_or_default(),
            mtime: update.mtime.unwrap_or_default(),
        })
    }
    fn update_metadata(&self, update: MetadataUpdate) -> VfsResult<()> {
        if update.rdev.is_some() {
            return Err(VfsError::OperationNotSupported);
        }
        let mut metadata = self.group.metadata.lock_irqsave();
        let old = metadata.entry(self.file).or_default();
        old.atime = update.atime.or(old.atime);
        old.mtime = update.mtime.or(old.mtime);
        old.owner = update.owner.or(old.owner);
        old.mode = update.mode.or(old.mode);
        Ok(())
    }
    fn filesystem(&self) -> &dyn FilesystemOps {
        self.fs.as_ref()
    }
    fn sync(&self, _: bool) -> VfsResult<()> {
        Ok(())
    }
    fn flags(&self) -> NodeFlags {
        NodeFlags::NON_CACHEABLE
    }
    fn into_any(self: Arc<Self>) -> Arc<dyn Any + Send + Sync> {
        self
    }
    fn xattr_ops(&self) -> Option<&dyn XattrOps> {
        self.fs.xattr.then_some(self)
    }
}

impl Entry {
    fn key(&self, name: &[u8]) -> VfsResult<(&'static str, Vec<u8>)> {
        self.ensure_online()?;
        if !name.starts_with(b"trusted.") && !name.starts_with(b"security.") {
            return Err(VfsError::OperationNotSupported);
        }
        Ok((self.file, name.to_vec()))
    }
}
impl XattrOps for Entry {
    fn get_xattr(&self, name: &[u8]) -> VfsResult<Vec<u8>> {
        self.group
            .attrs
            .lock_irqsave()
            .get(&self.key(name)?)
            .cloned()
            .ok_or(VfsError::DataMissing)
    }
    fn list_xattrs(&self) -> VfsResult<Vec<Vec<u8>>> {
        self.ensure_online()?;
        Ok(self
            .group
            .attrs
            .lock_irqsave()
            .keys()
            .filter(|(file, _)| *file == self.file)
            .map(|(_, key)| key.clone())
            .collect())
    }
    fn set_xattr(&self, name: &[u8], value: &[u8], mode: XattrSetMode) -> VfsResult<()> {
        let key = self.key(name)?;
        let mut attrs = self.group.attrs.lock_irqsave();
        let exists = attrs.contains_key(&key);
        match mode {
            XattrSetMode::Create if exists => return Err(VfsError::AlreadyExists),
            XattrSetMode::Replace if !exists => return Err(VfsError::DataMissing),
            _ => {}
        }
        attrs.insert(key, value.to_vec());
        Ok(())
    }
    fn remove_xattr(&self, name: &[u8]) -> VfsResult<()> {
        self.group
            .attrs
            .lock_irqsave()
            .remove(&self.key(name)?)
            .map(|_| ())
            .ok_or(VfsError::DataMissing)
    }
}
impl Pollable for Entry {
    fn poll(&self) -> IoEvents {
        IoEvents::IN | IoEvents::OUT
    }
    unsafe fn register_shared(&self, _: &mut dyn axpoll::SharedRegistrationSink, _: IoEvents) {}
}
impl FileNodeOps for Entry {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> VfsResult<usize> {
        let text = self.content()?;
        let bytes = text.as_bytes().get(offset as usize..).unwrap_or_default();
        let len = buf.len().min(bytes.len());
        buf[..len].copy_from_slice(&bytes[..len]);
        Ok(len)
    }
    fn write_at(&self, buf: &[u8], _: u64) -> VfsResult<usize> {
        self.ensure_online()?;
        let data = core::str::from_utf8(buf)
            .map_err(|_| VfsError::InvalidInput)?
            .trim();
        match self.file {
            "tasks" | "cgroup.procs" => {
                self.migrate(data.parse().map_err(|_| VfsError::InvalidInput)?)?
            }
            "notify_on_release" | "cgroup.clone_children" => {
                let flag = if self.file == "notify_on_release" {
                    &self.group.notify
                } else {
                    &self.group.clone_children
                };
                let value = match data {
                    "1" => true,
                    "0" => false,
                    _ => return Err(VfsError::InvalidInput),
                };
                flag.store(value, Ordering::Release);
            }
            "pids.max" => {
                let limit = if data == "max" {
                    usize::MAX
                } else {
                    data.parse::<u32>().map_err(|_| VfsError::InvalidInput)? as usize
                };
                self.group.limit.store(limit, Ordering::Release);
            }
            _ => return Err(VfsError::PermissionDenied),
        }
        Ok(buf.len())
    }
    fn append(&self, buf: &[u8]) -> VfsResult<(usize, u64)> {
        Ok((self.write_at(buf, 0)?, 0))
    }
    fn set_len(&self, len: u64) -> VfsResult<()> {
        if len == 0 {
            Ok(())
        } else {
            Err(VfsError::InvalidInput)
        }
    }
}

impl DirNodeOps for Entry {
    fn lookup(&self, name: &str) -> VfsResult<DirEntry> {
        self.ensure_online()?;
        let reference = Reference::new(Some(self.me()?), name.to_string());
        if let Some(file) = self.files().find(|f| *f == name) {
            let node = Arc::new(Self {
                fs: self.fs.clone(),
                group: self.group.clone(),
                dir: None,
                file,
            });
            return Ok(DirEntry::new_file(
                FileNode::new(node),
                NodeType::RegularFile,
                reference,
            ));
        }
        let group = self
            .group
            .children
            .lock_irqsave()
            .get(name)
            .cloned()
            .ok_or(VfsError::NotFound)?;
        Ok(Self::directory(self.fs.clone(), group, reference))
    }
    fn read_dir(&self, cursor: DirectoryCursor, sink: &mut dyn DirEntrySink) -> VfsResult<usize> {
        let me = self.me()?;
        let mut names: Vec<_> = [DOT, DOTDOT]
            .into_iter()
            .chain(self.files())
            .map(str::to_string)
            .collect();
        names.extend(self.group.children.lock_irqsave().keys().cloned());
        let mut count = 0;
        for (i, name) in names.iter().enumerate().skip(cursor.offset() as usize) {
            let entry = match name.as_str() {
                DOT => me.clone(),
                DOTDOT => me.parent().unwrap_or_else(|| me.clone()),
                _ => match self.lookup(name) {
                    Ok(entry) => entry,
                    Err(VfsError::NotFound) => continue,
                    Err(e) => return Err(e),
                },
            };
            let meta = entry.metadata()?;
            if !sink.accept(
                name.as_bytes(),
                meta.inode,
                meta.node_type,
                DirectoryCursor::new(i as u64 + 1),
            ) {
                break;
            }
            count += 1;
        }
        Ok(count)
    }
    fn is_cacheable(&self) -> bool {
        false
    }
    fn has_children(&self) -> VfsResult<bool> {
        Ok(!self.group.children.lock_irqsave().is_empty())
    }
    fn create(
        &self,
        name: &str,
        ty: NodeType,
        mode: NodePermission,
        uid: u32,
        gid: u32,
    ) -> VfsResult<DirEntry> {
        if ty != NodeType::Directory {
            return Err(VfsError::OperationNotPermitted);
        }
        let mut children = self.group.children.lock_irqsave();
        self.ensure_online()?;
        if self.files().any(|f| f == name) || children.contains_key(name) {
            return Err(VfsError::AlreadyExists);
        }
        let group = Group::new(Some(&self.group), name, (uid, gid), mode);
        let reference = Reference::new(Some(self.me()?), name.to_string());
        children.insert(name.to_string(), group.clone());
        self.fs.hierarchy.groups.fetch_add(1, Ordering::Relaxed);
        drop(children);
        Ok(Self::directory(self.fs.clone(), group, reference))
    }
    fn unlink(&self, name: &str, dir: bool) -> VfsResult<()> {
        if !dir || self.files().any(|f| f == name) {
            return Err(VfsError::OperationNotPermitted);
        }
        let mut children = self.group.children.lock_irqsave();
        let child = children.get(name).ok_or(VfsError::NotFound)?;
        let nested = child.children.lock_irqsave_nested(1);
        if !nested.is_empty() || child.count.load(Ordering::Acquire) != 0 {
            return Err(VfsError::ResourceBusy);
        }
        child.online.store(false, Ordering::Release);
        drop(nested);
        let removed = children.remove(name);
        self.fs.hierarchy.groups.fetch_sub(1, Ordering::Relaxed);
        drop(children);
        drop(removed);
        Ok(())
    }
    fn create_symlink(
        &self,
        _: &str,
        _: &str,
        _: NodePermission,
        _: u32,
        _: u32,
    ) -> VfsResult<DirEntry> {
        Err(VfsError::OperationNotPermitted)
    }
    fn link(&self, _: &str, _: &DirEntry) -> VfsResult<DirEntry> {
        Err(VfsError::OperationNotPermitted)
    }
    fn rename(
        &self,
        src: &str,
        dst_dir: &DirNode,
        dst: &str,
        options: RenameOptions,
    ) -> VfsResult<()> {
        if options.exchange() || options.whiteout() {
            return Err(VfsError::OperationNotSupported);
        }
        if !Arc::ptr_eq(&self.group, &dst_dir.downcast::<Self>()?.group)
            || self.files().any(|f| f == src)
        {
            return Err(VfsError::OperationNotPermitted);
        }
        let mut children = self.group.children.lock_irqsave();
        if !children.contains_key(src) {
            return Err(VfsError::NotFound);
        }
        if src == dst && !options.no_replace() {
            return Ok(());
        }
        if children.contains_key(dst) || self.files().any(|f| f == dst) {
            return Err(VfsError::AlreadyExists);
        }
        let child = children.remove(src).ok_or(VfsError::NotFound)?;
        *child.name.lock_irqsave() = dst.to_string();
        children.insert(dst.to_string(), child);
        Ok(())
    }
}
