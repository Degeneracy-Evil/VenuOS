use alloc::{string::ToString, sync::Arc, vec::Vec};
use core::any::Any;

use ax_cgroup::{CgroupError, CgroupNode};
use axfs_ng_vfs::{
    DirEntry, DirEntrySink, DirNode, DirNodeOps, DirectoryCursor, FileNode, Filesystem,
    FilesystemOps, Location, Metadata, MetadataUpdate, NodeOps, NodePermission, NodeType,
    Reference, RenameOptions, VfsError, VfsResult, WeakDirEntry,
    path::{DOT, DOTDOT},
};
use inherit_methods_macro::inherit_methods;

use super::{DirMaker, DirectRwFsFileOps, SimpleFs, SimpleFsNode, SpecialFsFile};

const CGROUP2_SUPER_MAGIC: u32 = 0x6367_7270;

#[derive(Clone, Copy)]
enum CgroupFileKind {
    Controllers,
    Procs,
    SubtreeControl,
    Kill,
    Events,
    CpuStat,
    CpuMax,
    Cpus,
    Mems,
    CpusEffective,
    MemsEffective,
    MemoryMax,
    MemoryMin,
    MemoryLow,
    MemorySwapMax,
    MemorySwapCurrent,
    MemoryCurrent,
    MemoryPeak,
    MemoryStat,
    MemoryEvents,
    PidsMax,
    PidsCurrent,
    PidsPeak,
    PidsEvents,
}

impl CgroupFileKind {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "cgroup.controllers" => Some(Self::Controllers),
            "cgroup.procs" => Some(Self::Procs),
            "cgroup.subtree_control" => Some(Self::SubtreeControl),
            "cgroup.events" => Some(Self::Events),
            "cgroup.kill" => Some(Self::Kill),
            "cpu.max" => Some(Self::CpuMax),
            "cpu.stat" => Some(Self::CpuStat),
            "cpuset.cpus" => Some(Self::Cpus),
            "cpuset.mems" => Some(Self::Mems),
            "cpuset.cpus.effective" => Some(Self::CpusEffective),
            "cpuset.mems.effective" => Some(Self::MemsEffective),
            "memory.max" => Some(Self::MemoryMax),
            "memory.swap.current" => Some(Self::MemorySwapCurrent),
            "memory.swap.max" => Some(Self::MemorySwapMax),
            "memory.low" => Some(Self::MemoryLow),
            "memory.min" => Some(Self::MemoryMin),
            "memory.current" => Some(Self::MemoryCurrent),
            "memory.peak" => Some(Self::MemoryPeak),
            "memory.stat" => Some(Self::MemoryStat),
            "memory.events" => Some(Self::MemoryEvents),
            "pids.max" => Some(Self::PidsMax),
            "pids.current" => Some(Self::PidsCurrent),
            "pids.peak" => Some(Self::PidsPeak),
            "pids.events" => Some(Self::PidsEvents),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Controllers => "cgroup.controllers",
            Self::Procs => "cgroup.procs",
            Self::SubtreeControl => "cgroup.subtree_control",
            Self::Events => "cgroup.events",
            Self::Kill => "cgroup.kill",
            Self::CpuStat => "cpu.stat",
            Self::CpuMax => "cpu.max",
            Self::Cpus => "cpuset.cpus",
            Self::Mems => "cpuset.mems",
            Self::CpusEffective => "cpuset.cpus.effective",
            Self::MemsEffective => "cpuset.mems.effective",
            Self::MemoryMax => "memory.max",
            Self::MemorySwapCurrent => "memory.swap.current",
            Self::MemorySwapMax => "memory.swap.max",
            Self::MemoryLow => "memory.low",
            Self::MemoryMin => "memory.min",
            Self::MemoryCurrent => "memory.current",
            Self::MemoryPeak => "memory.peak",
            Self::MemoryStat => "memory.stat",
            Self::MemoryEvents => "memory.events",
            Self::PidsMax => "pids.max",
            Self::PidsCurrent => "pids.current",
            Self::PidsPeak => "pids.peak",
            Self::PidsEvents => "pids.events",
        }
    }

    fn memory_limit(self) -> Option<ax_cgroup::MemoryLimit> {
        use ax_cgroup::MemoryLimit;
        Some(match self {
            Self::MemoryMax => MemoryLimit::Max,
            Self::MemoryMin => MemoryLimit::Min,
            Self::MemoryLow => MemoryLimit::Low,
            Self::MemorySwapMax => MemoryLimit::SwapMax,
            _ => return None,
        })
    }

    fn permission(self) -> NodePermission {
        let mode = match self {
            Self::CpuStat
            | Self::CpusEffective
            | Self::MemsEffective
            | Self::Controllers
            | Self::Events
            | Self::MemorySwapCurrent
            | Self::MemoryCurrent
            | Self::MemoryPeak
            | Self::MemoryStat
            | Self::MemoryEvents
            | Self::PidsCurrent
            | Self::PidsPeak
            | Self::PidsEvents => 0o444,
            Self::Kill => 0o200,
            Self::CpuMax
            | Self::Cpus
            | Self::Mems
            | Self::Procs
            | Self::SubtreeControl
            | Self::MemoryMax
            | Self::MemoryMin
            | Self::MemoryLow
            | Self::MemorySwapMax
            | Self::PidsMax => 0o644,
        };
        NodePermission::from_bits_truncate(mode)
    }

    fn is_available(self, cgroup: &CgroupNode) -> bool {
        match self {
            Self::CpuMax => cgroup.has_cpu_interface(),
            Self::Cpus | Self::Mems => cgroup.parent().is_some() && cgroup.has_cpuset(),
            Self::CpusEffective | Self::MemsEffective => cgroup.has_cpuset(),
            Self::Kill | Self::Events => cgroup.parent().is_some(),
            Self::MemoryMax
            | Self::MemoryMin
            | Self::MemoryLow
            | Self::MemorySwapMax
            | Self::MemorySwapCurrent
            | Self::MemoryCurrent
            | Self::MemoryPeak
            | Self::MemoryStat
            | Self::MemoryEvents => cgroup.memory().is_some(),
            Self::PidsMax | Self::PidsCurrent | Self::PidsPeak | Self::PidsEvents => {
                cgroup.has_pids_interface()
            }
            _ => true,
        }
    }
}

const CGROUP_FILES: [CgroupFileKind; 24] = [
    CgroupFileKind::Controllers,
    CgroupFileKind::Procs,
    CgroupFileKind::SubtreeControl,
    CgroupFileKind::Kill,
    CgroupFileKind::Events,
    CgroupFileKind::CpuStat,
    CgroupFileKind::CpuMax,
    CgroupFileKind::Cpus,
    CgroupFileKind::Mems,
    CgroupFileKind::CpusEffective,
    CgroupFileKind::MemsEffective,
    CgroupFileKind::MemoryMax,
    CgroupFileKind::MemorySwapCurrent,
    CgroupFileKind::MemorySwapMax,
    CgroupFileKind::MemoryLow,
    CgroupFileKind::MemoryMin,
    CgroupFileKind::MemoryCurrent,
    CgroupFileKind::MemoryPeak,
    CgroupFileKind::MemoryStat,
    CgroupFileKind::MemoryEvents,
    CgroupFileKind::PidsMax,
    CgroupFileKind::PidsCurrent,
    CgroupFileKind::PidsPeak,
    CgroupFileKind::PidsEvents,
];

struct CgroupFile {
    cgroup: Arc<CgroupNode>,
    kind: CgroupFileKind,
    fs: Arc<SimpleFs>,
    opener: Option<crate::cgroup::ProcsOpener>,
}

// Reopening through /proc/self/fd must create a new opener, while dup and
// inherited descriptors retain the existing open file description.
pub(crate) fn bind_procs_opener(
    current: &crate::task::UserTaskRef,
    location: &Location,
) -> Option<Location> {
    if location.filesystem().name() != "cgroup2" {
        return None;
    }
    let file = location
        .entry()
        .downcast::<SpecialFsFile<CgroupFile>>()
        .ok()?;
    let source = &file.ops;
    if !matches!(source.kind, CgroupFileKind::Procs) {
        return None;
    }
    let bound = SpecialFsFile::new_regular_with_perm(
        source.fs.clone(),
        CgroupFile {
            fs: source.fs.clone(),
            cgroup: source.cgroup.clone(),
            kind: source.kind,
            opener: Some(crate::cgroup::ProcsOpener::new(current)),
        },
        source.kind.permission(),
    );
    let entry = DirEntry::new_file(
        FileNode::new(bound),
        NodeType::RegularFile,
        Reference::new(location.entry().parent(), source.kind.name().to_string()),
    );
    Some(Location::new(location.mountpoint().clone(), entry))
}

impl CgroupFile {
    fn memory(&self) -> VfsResult<&ax_cgroup::MemoryAccount> {
        self.cgroup
            .memory()
            .map(Arc::as_ref)
            .ok_or(VfsError::NotFound)
    }

    fn read_content(&self) -> VfsResult<Vec<u8>> {
        if !self.cgroup.is_online() {
            return Err(VfsError::NotFound);
        }
        Ok(match self.kind {
            CgroupFileKind::Events => {
                // This hierarchy has no freezer yet.
                alloc::format!(
                    "populated {}\nfrozen 0\n",
                    u8::from(self.cgroup.populated())
                )
                .into_bytes()
            }
            CgroupFileKind::Controllers => crate::cgroup::controllers_text(&self.cgroup)
                .as_bytes()
                .to_vec(),
            CgroupFileKind::Procs => {
                let current = crate::task::current_user_task();
                crate::cgroup::procs_text(&current, &self.cgroup).into_bytes()
            }
            CgroupFileKind::SubtreeControl => crate::cgroup::subtree_control_text(&self.cgroup)
                .as_bytes()
                .to_vec(),
            CgroupFileKind::Kill => Vec::new(),
            CgroupFileKind::CpuMax => self
                .cgroup
                .cpu_max()
                .map_err(crate::StarryError::from)?
                .into_bytes(),
            CgroupFileKind::CpuStat => crate::cgroup::cpu::stat(&self.cgroup).into_bytes(),
            CgroupFileKind::Cpus
            | CgroupFileKind::Mems
            | CgroupFileKind::CpusEffective
            | CgroupFileKind::MemsEffective => {
                if !self.kind.is_available(&self.cgroup) {
                    return Err(VfsError::NotFound);
                }
                let mems = matches!(
                    self.kind,
                    CgroupFileKind::Mems | CgroupFileKind::MemsEffective
                );
                let effective = matches!(
                    self.kind,
                    CgroupFileKind::CpusEffective | CgroupFileKind::MemsEffective
                );
                self.cgroup
                    .cpuset_text(
                        mems,
                        if mems { 1 } else { ax_runtime::hal::cpu_num() },
                        effective,
                    )
                    .into_bytes()
            }
            CgroupFileKind::MemoryMax
            | CgroupFileKind::MemoryLow
            | CgroupFileKind::MemoryMin
            | CgroupFileKind::MemorySwapMax => self
                .memory()?
                .limit_text(self.kind.memory_limit().ok_or(VfsError::InvalidInput)?)
                .into_bytes(),
            CgroupFileKind::MemorySwapCurrent => {
                alloc::format!("{}\n", self.memory()?.swap_current()).into_bytes()
            }
            CgroupFileKind::MemoryCurrent => {
                alloc::format!("{}\n", self.memory()?.current()).into_bytes()
            }
            CgroupFileKind::MemoryPeak => {
                alloc::format!("{}\n", self.memory()?.peak()).into_bytes()
            }
            CgroupFileKind::MemoryStat => self.memory()?.stat_text().into_bytes(),
            CgroupFileKind::MemoryEvents => self.memory()?.events_text().into_bytes(),
            CgroupFileKind::PidsMax => crate::cgroup::pids_max_text(&self.cgroup)?.into_bytes(),
            CgroupFileKind::PidsCurrent => {
                crate::cgroup::pids_current_text(&self.cgroup)?.into_bytes()
            }
            CgroupFileKind::PidsPeak => crate::cgroup::pids_peak_text(&self.cgroup)?.into_bytes(),
            CgroupFileKind::PidsEvents => {
                crate::cgroup::pids_events_text(&self.cgroup)?.into_bytes()
            }
        })
    }
}

impl DirectRwFsFileOps for CgroupFile {
    fn refresh_attributes(&self, metadata: &mut Metadata) {
        let attrs = self
            .cgroup
            .permissions(self.kind.name(), self.kind.permission().bits());
        metadata.mode = NodePermission::from_bits_truncate(attrs.mode);
        metadata.uid = attrs.uid;
        metadata.gid = attrs.gid;
    }

    fn store_attributes(&self, update: &MetadataUpdate) {
        self.cgroup.update_permissions(
            self.kind.name(),
            self.kind.permission().bits(),
            update.owner,
            update.mode.map(|mode| mode.bits()),
        );
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> VfsResult<usize> {
        let content = self.read_content()?;
        let offset = offset as usize;
        if offset >= content.len() {
            return Ok(0);
        }

        let content = &content[offset..];
        let read = content.len().min(buf.len());
        buf[..read].copy_from_slice(&content[..read]);
        Ok(read)
    }

    fn write_at(&self, buf: &[u8], _offset: u64) -> VfsResult<usize> {
        if !self.cgroup.is_online() {
            return Err(VfsError::NotFound);
        }
        match self.kind {
            CgroupFileKind::CpuMax => {
                let text = core::str::from_utf8(buf).map_err(|_| VfsError::InvalidInput)?;
                crate::cgroup::cpu::write_max(&self.cgroup, text)?;
            }
            CgroupFileKind::Cpus | CgroupFileKind::Mems => {
                let text = core::str::from_utf8(buf).map_err(|_| VfsError::InvalidInput)?;
                crate::cgroup::cpu::write_mask(
                    &self.cgroup,
                    matches!(self.kind, CgroupFileKind::Mems),
                    text,
                )?;
            }
            CgroupFileKind::CpuStat
            | CgroupFileKind::CpusEffective
            | CgroupFileKind::MemsEffective
            | CgroupFileKind::Controllers
            | CgroupFileKind::Events => {
                return Err(VfsError::PermissionDenied);
            }
            CgroupFileKind::Procs => {
                let current = crate::task::current_user_task();
                let opener = self.opener.as_ref().ok_or(VfsError::PermissionDenied)?;
                crate::cgroup::write_procs(&current, opener, self.cgroup.clone(), buf)?
            }
            CgroupFileKind::SubtreeControl => {
                crate::cgroup::write_subtree_control(&self.cgroup, buf)?
            }
            CgroupFileKind::Kill => crate::cgroup::write_kill(&self.cgroup, buf)?,
            CgroupFileKind::MemoryMax
            | CgroupFileKind::MemoryLow
            | CgroupFileKind::MemoryMin
            | CgroupFileKind::MemorySwapMax => {
                let text = core::str::from_utf8(buf).map_err(|_| VfsError::InvalidInput)?;
                self.memory()?
                    .set_limit(
                        self.kind.memory_limit().ok_or(VfsError::InvalidInput)?,
                        text,
                    )
                    .map_err(cgroup_error_to_vfs_error)?;
            }
            CgroupFileKind::MemorySwapCurrent
            | CgroupFileKind::MemoryCurrent
            | CgroupFileKind::MemoryPeak
            | CgroupFileKind::MemoryStat
            | CgroupFileKind::MemoryEvents => return Err(VfsError::PermissionDenied),
            CgroupFileKind::PidsMax => crate::cgroup::write_pids_max(&self.cgroup, buf)?,
            CgroupFileKind::PidsCurrent | CgroupFileKind::PidsPeak | CgroupFileKind::PidsEvents => {
                return Err(VfsError::OperationNotPermitted);
            }
        }
        Ok(buf.len())
    }
}

struct CgroupDir {
    node: SimpleFsNode,
    this: WeakDirEntry,
    fs: Arc<SimpleFs>,
    cgroup: Arc<CgroupNode>,
}

impl CgroupDir {
    fn new(fs: Arc<SimpleFs>, cgroup: Arc<CgroupNode>, this: WeakDirEntry) -> Arc<Self> {
        Arc::new(Self {
            node: SimpleFsNode::new(
                fs.clone(),
                NodeType::Directory,
                NodePermission::from_bits_truncate(0o755),
            ),
            this,
            fs,
            cgroup,
        })
    }

    fn new_maker(fs: Arc<SimpleFs>, cgroup: Arc<CgroupNode>) -> DirMaker {
        Arc::new(move |this| Self::new(fs.clone(), cgroup.clone(), this))
    }

    fn this_entry(&self) -> VfsResult<DirEntry> {
        self.this.upgrade().ok_or(VfsError::NotFound)
    }

    fn file_entry(&self, kind: CgroupFileKind) -> VfsResult<DirEntry> {
        if !self.cgroup.is_online() || !kind.is_available(&self.cgroup) {
            return Err(VfsError::NotFound);
        }
        let file = SpecialFsFile::new_regular_with_perm(
            self.fs.clone(),
            CgroupFile {
                cgroup: self.cgroup.clone(),
                fs: self.fs.clone(),
                opener: None,
                kind,
            },
            kind.permission(),
        );
        let reference = Reference::new(self.this.upgrade(), kind.name().to_string());
        Ok(DirEntry::new_file(
            FileNode::new(file),
            NodeType::RegularFile,
            reference,
        ))
    }

    fn child_dir_entry(&self, name: &str, cgroup: Arc<CgroupNode>) -> DirEntry {
        let maker = Self::new_maker(self.fs.clone(), cgroup);
        let reference = Reference::new(self.this.upgrade(), name.to_string());
        DirEntry::new_dir(|this| DirNode::new(maker(this)), reference)
    }
}

#[inherit_methods(from = "self.node")]
impl NodeOps for CgroupDir {
    fn inode(&self) -> u64;

    fn metadata(&self) -> VfsResult<Metadata> {
        let mut metadata = self.node.metadata()?;
        let attrs = self.cgroup.permissions(DOT, 0o755);
        metadata.mode = NodePermission::from_bits_truncate(attrs.mode);
        metadata.uid = attrs.uid;
        metadata.gid = attrs.gid;
        Ok(metadata)
    }

    fn update_metadata(&self, update: MetadataUpdate) -> VfsResult<()> {
        let owner = update.owner;
        let mode = update.mode.map(|mode| mode.bits());
        self.node.update_metadata(update)?;
        self.cgroup.update_permissions(DOT, 0o755, owner, mode);
        Ok(())
    }

    fn filesystem(&self) -> &dyn FilesystemOps;

    fn sync(&self, data_only: bool) -> VfsResult<()>;

    fn into_any(self: Arc<Self>) -> Arc<dyn Any + Send + Sync> {
        self
    }
}

impl DirNodeOps for CgroupDir {
    fn read_dir(&self, cursor: DirectoryCursor, sink: &mut dyn DirEntrySink) -> VfsResult<usize> {
        let mut names = Vec::new();
        names.push(DOT.to_string());
        names.push(DOTDOT.to_string());
        for kind in CGROUP_FILES {
            if kind.is_available(&self.cgroup) {
                names.push(kind.name().to_string());
            }
        }
        names.extend(self.cgroup.child_names());

        let this_entry = self.this_entry()?;
        let this_dir = this_entry.as_dir()?;
        let mut count = 0;
        for (i, name) in names.iter().enumerate().skip(cursor.offset() as usize) {
            let metadata = match name.as_str() {
                DOT => this_entry.metadata(),
                DOTDOT => this_entry
                    .parent()
                    .map_or_else(|| this_entry.metadata(), |parent| parent.metadata()),
                other => this_dir.lookup(other)?.metadata(),
            }?;
            if !sink.accept(
                name.as_bytes(),
                metadata.inode,
                metadata.node_type,
                DirectoryCursor::new(i as u64 + 1),
            ) {
                break;
            }
            count += 1;
        }
        Ok(count)
    }

    fn lookup(&self, name: &str) -> VfsResult<DirEntry> {
        if let Some(kind) = CgroupFileKind::from_name(name) {
            return self.file_entry(kind);
        }

        let child = self
            .cgroup
            .lookup_child(name)
            .map_err(cgroup_error_to_vfs_error)?;
        Ok(self.child_dir_entry(name, child))
    }

    fn is_cacheable(&self) -> bool {
        false
    }

    fn has_children(&self) -> VfsResult<bool> {
        Ok(!self.cgroup.child_names().is_empty())
    }

    fn create(
        &self,
        name: &str,
        node_type: NodeType,
        permission: NodePermission,
        uid: u32,
        gid: u32,
    ) -> VfsResult<DirEntry> {
        if CgroupFileKind::from_name(name).is_some() {
            return Err(VfsError::AlreadyExists);
        }
        if node_type != NodeType::Directory {
            return Err(VfsError::OperationNotPermitted);
        }

        let child = self
            .cgroup
            .create_child(name)
            .map_err(cgroup_error_to_vfs_error)?;
        child.update_permissions(DOT, 0o755, Some((uid, gid)), Some(permission.bits()));
        Ok(self.child_dir_entry(name, child))
    }

    fn create_symlink(
        &self,
        _name: &str,
        _target: &str,
        _permission: NodePermission,
        _uid: u32,
        _gid: u32,
    ) -> VfsResult<DirEntry> {
        Err(VfsError::OperationNotPermitted)
    }

    fn link(&self, _name: &str, _node: &DirEntry) -> VfsResult<DirEntry> {
        Err(VfsError::OperationNotPermitted)
    }

    fn unlink(&self, name: &str, _is_dir: bool) -> VfsResult<()> {
        if CgroupFileKind::from_name(name).is_some() {
            return Err(VfsError::OperationNotPermitted);
        }
        self.cgroup
            .remove_child(name)
            .map_err(cgroup_error_to_vfs_error)
    }

    fn rename(
        &self,
        _src_name: &str,
        _dst_dir: &DirNode,
        _dst_name: &str,
        _options: RenameOptions,
    ) -> VfsResult<()> {
        Err(VfsError::OperationNotPermitted)
    }
}

fn cgroup_error_to_vfs_error(error: CgroupError) -> VfsError {
    match error {
        CgroupError::NotInitialized | CgroupError::InvalidInput => VfsError::InvalidInput,
        CgroupError::NotFound => VfsError::NotFound,
        CgroupError::AlreadyExists => VfsError::AlreadyExists,
        CgroupError::ResourceBusy => VfsError::ResourceBusy,
        CgroupError::LimitExceeded => VfsError::WouldBlock,
        CgroupError::NoSuchProcess => VfsError::NotFound,
        CgroupError::DirectoryNotEmpty => VfsError::DirectoryNotEmpty,
    }
}

/// Create a cgroup2 filesystem rooted at a stable namespace snapshot.
pub(crate) fn new_cgroup2fs(root: Arc<CgroupNode>) -> Filesystem {
    SimpleFs::new_with("cgroup2".into(), CGROUP2_SUPER_MAGIC, move |fs| {
        CgroupDir::new_maker(fs, root)
    })
}

/// Return the cgroup node represented by an open cgroup2 directory.
pub(crate) fn node_from_location(location: &Location) -> Option<Arc<CgroupNode>> {
    location
        .entry()
        .downcast::<CgroupDir>()
        .ok()
        .map(|directory| directory.cgroup.clone())
}
