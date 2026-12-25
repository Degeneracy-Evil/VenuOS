use alloc::{borrow::Cow, string::String, sync::Arc, vec::Vec};
use core::ffi::{c_char, c_void};

use ax_fs_ng::vfs::is_mount_busy as fs_is_mount_busy;
use axfs_ng_vfs::{Filesystem, MetadataUpdate, Mountpoint, NodePermission};
use axpoll::{IoEvents, Pollable};
use linux_raw_sys::general::{
    AT_EMPTY_PATH, AT_NO_AUTOMOUNT, AT_RECURSIVE, AT_SYMLINK_NOFOLLOW, FSMOUNT_CLOEXEC,
    FSOPEN_CLOEXEC, FSPICK_CLOEXEC, FSPICK_EMPTY_PATH, FSPICK_NO_AUTOMOUNT,
    FSPICK_SYMLINK_NOFOLLOW, MOUNT_ATTR__ATIME, MOUNT_ATTR_NOATIME, MOUNT_ATTR_NODEV,
    MOUNT_ATTR_NODIRATIME, MOUNT_ATTR_NOEXEC, MOUNT_ATTR_NOSUID, MOUNT_ATTR_NOSYMFOLLOW,
    MOUNT_ATTR_RDONLY, MOUNT_ATTR_STRICTATIME, MOVE_MOUNT_F_AUTOMOUNTS, MOVE_MOUNT_F_EMPTY_PATH,
    MOVE_MOUNT_F_SYMLINKS, MOVE_MOUNT_T_AUTOMOUNTS, MOVE_MOUNT_T_EMPTY_PATH, MOVE_MOUNT_T_SYMLINKS,
    O_PATH, OPEN_TREE_CLOEXEC, OPEN_TREE_CLONE, fsconfig_command,
};

use crate::{
    Errno, StarryError, StarryResult,
    file::{Directory, FD_TABLE, File, FileLike},
    mm::{VmPtr, vm_load_string},
    pseudofs::{
        MemoryFs,
        dev::{
            new_devptsfs,
            tty::{DevPtsMount, DevPtsOptions},
        },
        overlay::OverlayOptions,
    },
    sync::Mutex,
    task::tasks,
};

#[cfg(all(test, axtest))]
mod tests;

const MNT_FORCE: i32 = 1;
const MNT_DETACH: i32 = 2;
const MNT_EXPIRE: i32 = 4;
const UMOUNT_NOFOLLOW: i32 = 8;

const MS_RDONLY: i32 = 1;
const MS_NOSUID: i32 = 2;
const MS_NODEV: i32 = 4;
const MS_NOEXEC: i32 = 8;
const MS_NOSYMFOLLOW: i32 = 256;
const MS_NODIRATIME: i32 = 1 << 11;
const MS_NOATIME: i32 = 1 << 10;
const MS_RELATIME: i32 = 1 << 21;
const MS_STRICTATIME: i32 = 1 << 24;
const MS_REMOUNT: i32 = 1 << 5;
const MS_BIND: i32 = 1 << 12;
const MS_MOVE: i32 = 1 << 13;
const MS_REC: i32 = 1 << 14;
const MS_SILENT: i32 = 1 << 15;
const MS_UNBINDABLE: i32 = 1 << 17;
const MS_PRIVATE: i32 = 1 << 18;
const MS_SLAVE: i32 = 1 << 19;
const MS_SHARED: i32 = 1 << 20;

const MOUNT_OPTION_FLAGS: i32 = MS_RDONLY
    | MS_NOSUID
    | MS_NODEV
    | MS_NOEXEC
    | MS_NOSYMFOLLOW
    | MS_NODIRATIME
    | MS_NOATIME
    | MS_RELATIME
    | MS_STRICTATIME;

const PROPAGATION_FLAGS: i32 = MS_SHARED | MS_PRIVATE | MS_SLAVE | MS_UNBINDABLE;
const VALID_UMOUNT_FLAGS: i32 = MNT_FORCE | MNT_DETACH | MNT_EXPIRE | UMOUNT_NOFOLLOW;

const SUPPORTED_FSMOUNT_ATTRIBUTES: u32 = MOUNT_ATTR_RDONLY
    | MOUNT_ATTR_NOSUID
    | MOUNT_ATTR_NODEV
    | MOUNT_ATTR_NOEXEC
    | MOUNT_ATTR_NODIRATIME
    | MOUNT_ATTR_NOSYMFOLLOW
    | MOUNT_ATTR__ATIME;
const MOUNT_ATTR_SIZE_VER0: usize = core::mem::size_of::<MountAttr>();
const SUPPORTED_MOUNT_SETATTR_ATTRIBUTES: u64 = SUPPORTED_FSMOUNT_ATTRIBUTES as u64;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::AnyBitPattern)]
pub struct MountAttr {
    attr_set: u64,
    attr_clr: u64,
    propagation: u64,
    userns_fd: u64,
}

fn parse_devpts_mode(value: &str) -> StarryResult<NodePermission> {
    let mode = u16::from_str_radix(value, 8).map_err(|_| StarryError::InvalidInput)?;
    NodePermission::from_bits(mode).ok_or(StarryError::InvalidInput)
}

enum DevPtsInstanceKind {
    Legacy,
    New,
}

fn parse_devpts_options(
    current: &crate::task::UserTaskRef,
    data: *const c_void,
) -> crate::StarryResult<DevPtsMount> {
    let mut options = DevPtsOptions::mounted();
    let mut instance = DevPtsInstanceKind::Legacy;
    if data.is_null() {
        return Ok(DevPtsMount::Legacy(options));
    }

    for item in vm_load_string(current, data.cast())?.split(',') {
        if item.is_empty() {
            continue;
        }
        if item == "newinstance" {
            instance = DevPtsInstanceKind::New;
            continue;
        }
        let (key, value) = item.split_once('=').ok_or(StarryError::InvalidInput)?;
        match key {
            "mode" => options.slave_mode = parse_devpts_mode(value)?,
            "gid" => {
                options.slave_gid = Some(value.parse().map_err(|_| StarryError::InvalidInput)?);
            }
            "ptmxmode" => options.ptmx_mode = parse_devpts_mode(value)?,
            _ => return Err(StarryError::InvalidInput),
        }
    }
    Ok(match instance {
        DevPtsInstanceKind::Legacy => DevPtsMount::Legacy(options),
        DevPtsInstanceKind::New => DevPtsMount::NewInstance(options),
    })
}

fn parse_overlay_options(
    current: &crate::task::UserTaskRef,
    data: *const c_void,
) -> StarryResult<(Vec<String>, Option<String>, Option<String>)> {
    if data.is_null() {
        return Err(StarryError::InvalidInput);
    }
    let data = vm_load_string(current, data.cast())?;
    let mut lowerdir = None;
    let mut upperdir = None;
    let mut workdir = None;

    for item in data.split(',') {
        let Some((key, value)) = item.split_once('=') else {
            continue;
        };
        match key {
            "lowerdir" => lowerdir = Some(value),
            "upperdir" => upperdir = Some(value),
            "workdir" => workdir = Some(value),
            "index" | "redirect_dir" if value != "off" => {
                return Err(StarryError::OperationNotSupported);
            }
            _ => {}
        }
    }

    let lower_dirs = lowerdir
        .ok_or(StarryError::InvalidInput)?
        .split(':')
        .filter(|path| !path.is_empty())
        .map(String::from)
        .collect::<Vec<_>>();
    if lower_dirs.is_empty() {
        return Err(StarryError::InvalidInput);
    }

    if upperdir.is_some() != workdir.is_some() {
        return Err(StarryError::InvalidInput);
    }

    Ok((
        lower_dirs,
        upperdir.map(String::from),
        workdir.map(String::from),
    ))
}

fn fd_points_to_mount(fd: &dyn FileLike, mp: &Arc<axfs_ng_vfs::Mountpoint>) -> bool {
    fd.downcast_ref::<File>()
        .is_some_and(|f| Arc::ptr_eq(f.inner().location().mountpoint(), mp))
        || fd
            .downcast_ref::<crate::file::Pipe>()
            .and_then(crate::file::Pipe::named_file)
            .is_some_and(|f| Arc::ptr_eq(f.inner().location().mountpoint(), mp))
        || fd
            .downcast_ref::<Directory>()
            .is_some_and(|d| Arc::ptr_eq(d.inner().mountpoint(), mp))
}

fn has_writable_open(mount: &Mountpoint) -> bool {
    tasks().into_iter().any(|task| {
        let table = task.as_thread().clone_scope_item(&FD_TABLE);
        let table = table.read();
        table.ids().any(|id| {
            table.get(id).is_some_and(|fd| {
                fd.inner.downcast_ref::<File>().is_some_and(|file| {
                    file.inner()
                        .flags()
                        .contains(ax_fs_ng::vfs::FileFlags::WRITE)
                        && file.inner().location().mountpoint().filesystem_id()
                            == mount.filesystem_id()
                })
            })
        })
    })
}

fn is_mount_busy(mp: &Arc<axfs_ng_vfs::Mountpoint>) -> bool {
    if fs_is_mount_busy(mp) {
        return true;
    }
    let tasks = tasks();
    for task in tasks {
        let fd_table = task.as_thread().clone_scope_item(&FD_TABLE);
        let table = fd_table.read();
        if table.ids().any(|id| {
            table
                .get(id)
                .is_some_and(|fd| fd_points_to_mount(&*fd.inner, mp))
        }) {
            return true;
        }
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MountContextKind {
    Tmpfs,
    Ramfs,
    DevPts,
    Picked,
    #[cfg(feature = "ext4")]
    Block {
        legacy: bool,
    },
}

struct MountContextState {
    filesystem: Option<Filesystem>,
    source: Option<String>,
    root_mode: NodePermission,
    devpts_options: DevPtsOptions,
    tmpfs_size_limit: Option<u64>,
    unsupported_tmpfs_limits: bool,
    readonly: Option<bool>,
    mounts: Vec<Arc<Mountpoint>>,
}

struct MountContext {
    kind: MountContextKind,
    state: Mutex<MountContextState>,
}

impl MountContext {
    fn new(kind: MountContextKind) -> Self {
        Self {
            kind,
            state: Mutex::new(MountContextState {
                filesystem: None,
                source: None,
                root_mode: NodePermission::from_bits_truncate(
                    if matches!(kind, MountContextKind::Tmpfs) {
                        0o1777
                    } else {
                        0o755
                    },
                ),
                devpts_options: DevPtsOptions::mounted(),
                tmpfs_size_limit: None,
                unsupported_tmpfs_limits: false,
                readonly: None,
                mounts: Vec::new(),
            }),
        }
    }
}

impl FileLike for MountContext {
    fn validate_write_access(&self) -> StarryResult {
        Err(StarryError::InvalidInput)
    }

    fn path(&self) -> Cow<'_, str> {
        "anon_inode:[fscontext]".into()
    }
}

impl Pollable for MountContext {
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

fn mounted_tmpfs(size: Option<u64>) -> axfs_ng_vfs::Filesystem {
    match size {
        None => crate::pseudofs::default_tmpfs().0,
        Some(0) => MemoryFs::new(),
        Some(bytes) => MemoryFs::new_with_block_limit(bytes).0,
    }
}

fn parse_tmpfs_size(value: &str) -> StarryResult<u64> {
    const PAGE_SIZE: u64 = 4096;

    let bytes = if let Some(percent) = value.strip_suffix('%') {
        let percent = percent
            .parse::<u64>()
            .map_err(|_| StarryError::InvalidInput)?;
        if percent == 0 || percent > 100 {
            return Err(StarryError::InvalidInput);
        }
        let total_pages = (ax_runtime::hal::mem::total_ram_size() as u64).div_ceil(PAGE_SIZE);
        total_pages
            .checked_mul(percent)
            .ok_or(StarryError::InvalidInput)?
            .div_ceil(100)
            .checked_mul(PAGE_SIZE)
            .ok_or(StarryError::InvalidInput)?
    } else {
        let (number, multiplier) = match value.as_bytes().last().copied() {
            Some(b'k' | b'K') => (&value[..value.len() - 1], 1_u64 << 10),
            Some(b'm' | b'M') => (&value[..value.len() - 1], 1_u64 << 20),
            Some(b'g' | b'G') => (&value[..value.len() - 1], 1_u64 << 30),
            Some(b't' | b'T') => (&value[..value.len() - 1], 1_u64 << 40),
            Some(b'p' | b'P') => (&value[..value.len() - 1], 1_u64 << 50),
            Some(b'e' | b'E') => (&value[..value.len() - 1], 1_u64 << 60),
            _ => (value, 1),
        };
        number
            .parse::<u64>()
            .map_err(|_| StarryError::InvalidInput)?
            .checked_mul(multiplier)
            .ok_or(StarryError::InvalidInput)?
    };

    if bytes == 0 {
        return Err(StarryError::InvalidInput);
    }
    bytes
        .checked_add(PAGE_SIZE - 1)
        .map(|size| size / PAGE_SIZE * PAGE_SIZE)
        .ok_or(StarryError::InvalidInput)
}

fn mount_location(
    current: &crate::task::UserTaskRef,
    dirfd: i32,
    path: &str,
    flags: u32,
) -> StarryResult<axfs_ng_vfs::Location> {
    super::stat::lookup_stat(current, dirfd, Some(path), flags)?
        .into_file()
        .ok_or(StarryError::InvalidInput)
}

pub fn sys_open_tree(
    current: &crate::task::UserTaskRef,
    dirfd: i32,
    path: *const c_char,
    flags: u32,
) -> StarryResult<isize> {
    let lookup = AT_EMPTY_PATH | AT_NO_AUTOMOUNT | AT_SYMLINK_NOFOLLOW;
    if flags & !(lookup | OPEN_TREE_CLONE | AT_RECURSIVE | OPEN_TREE_CLOEXEC) != 0
        || (flags & AT_RECURSIVE != 0 && flags & OPEN_TREE_CLONE == 0)
    {
        return Err(StarryError::InvalidInput);
    }
    if flags & OPEN_TREE_CLONE != 0 && !current.as_thread().cred().has_cap_sys_admin() {
        return Err(StarryError::OperationNotPermitted);
    }
    let loc = mount_location(
        current,
        dirfd,
        &vm_load_string(current, path)?,
        flags & lookup,
    )?;
    loc.check_is_dir()?;
    let dir = if flags & OPEN_TREE_CLONE != 0 {
        let tree = Mountpoint::detached_bind(&loc, flags & AT_RECURSIVE != 0)?;
        Directory::new_detached_mount(tree.root_location(), O_PATH)
    } else {
        Directory::new(loc, O_PATH)
    };
    Ok(dir.add_to_fd_table(flags & OPEN_TREE_CLOEXEC != 0)? as isize)
}

pub fn sys_fspick(
    current: &crate::task::UserTaskRef,
    dirfd: i32,
    path: *const c_char,
    flags: u32,
) -> StarryResult<isize> {
    if flags & !(FSPICK_CLOEXEC | FSPICK_SYMLINK_NOFOLLOW | FSPICK_NO_AUTOMOUNT | FSPICK_EMPTY_PATH)
        != 0
    {
        return Err(StarryError::InvalidInput);
    }
    if !current.as_thread().cred().has_cap_sys_admin() {
        return Err(StarryError::OperationNotPermitted);
    }
    let mut lookup = 0;
    if flags & FSPICK_SYMLINK_NOFOLLOW != 0 {
        lookup |= AT_SYMLINK_NOFOLLOW;
    }
    if flags & FSPICK_EMPTY_PATH != 0 {
        lookup |= AT_EMPTY_PATH;
    }
    let loc = mount_location(current, dirfd, &vm_load_string(current, path)?, lookup)?;
    if !loc.is_root_of_mount() {
        return Err(StarryError::InvalidInput);
    }
    let ctx = MountContext::new(MountContextKind::Picked);
    ctx.state.lock().mounts.push(loc.mountpoint().clone());
    Ok(ctx.add_to_fd_table(flags & FSPICK_CLOEXEC != 0)? as isize)
}

pub fn sys_fsopen(
    current: &crate::task::UserTaskRef,
    fs_name: *const c_char,
    flags: u32,
) -> crate::StarryResult<isize> {
    if flags & !FSOPEN_CLOEXEC != 0 {
        return Err(StarryError::InvalidInput);
    }
    if !current.as_thread().cred().has_cap_sys_admin() {
        return Err(crate::StarryError::OperationNotPermitted);
    }

    let kind = match vm_load_string(current, fs_name)?.as_str() {
        "tmpfs" => MountContextKind::Tmpfs,
        "ramfs" => MountContextKind::Ramfs,
        "devpts" => MountContextKind::DevPts,
        #[cfg(feature = "ext4")]
        name @ ("ext2" | "ext4") => MountContextKind::Block {
            legacy: name == "ext2",
        },
        _ => return Err(StarryError::NoSuchDevice),
    };
    MountContext::new(kind)
        .add_to_fd_table(flags & FSOPEN_CLOEXEC != 0)
        .map(|fd| fd as isize)
}

pub fn sys_fsconfig(
    current: &crate::task::UserTaskRef,
    fs_fd: i32,
    command: u32,
    key: *const c_char,
    value: *const c_void,
    aux: i32,
) -> crate::StarryResult<isize> {
    if !current.as_thread().cred().has_cap_sys_admin() {
        return Err(crate::StarryError::OperationNotPermitted);
    }
    // Validate the tagged key/value ABI before interpreting any userspace
    // pointer. A negative dirfd is legal only for AT_FDCWD.
    use fsconfig_command::*;
    let valid = match command {
        x if x == FSCONFIG_SET_FLAG as u32 => !key.is_null() && value.is_null() && aux == 0,
        x if x == FSCONFIG_SET_STRING as u32 => !key.is_null() && !value.is_null() && aux == 0,
        x if x == FSCONFIG_SET_BINARY as u32 => {
            !key.is_null() && !value.is_null() && (1..=1048576).contains(&aux)
        }
        x if x == FSCONFIG_SET_PATH as u32 || x == FSCONFIG_SET_PATH_EMPTY as u32 => {
            !key.is_null()
                && !value.is_null()
                && (aux >= 0 || aux == linux_raw_sys::general::AT_FDCWD)
        }
        x if x == FSCONFIG_SET_FD as u32 => !key.is_null() && value.is_null() && aux >= 0,
        x if x == FSCONFIG_CMD_CREATE as u32 || x == FSCONFIG_CMD_RECONFIGURE as u32 => {
            key.is_null() && value.is_null() && aux == 0
        }
        _ => return Err(StarryError::OperationNotSupported),
    };
    if !valid || fs_fd < 0 {
        return Err(StarryError::InvalidInput);
    }
    let context = MountContext::from_fd(fs_fd)?;
    let mut state = context.state.lock();

    match command {
        command if command == fsconfig_command::FSCONFIG_SET_STRING as u32 => {
            if key.is_null() || value.is_null() || aux != 0 || state.filesystem.is_some() {
                return Err(StarryError::InvalidInput);
            }
            let key = vm_load_string(current, key)?;
            let value = vm_load_string(current, value.cast())?;
            match (context.kind, key.as_str()) {
                // All supported mounts already use asynchronous I/O. An
                // explicit request for synchronous writeback is unsupported.
                (_, "sync") if matches!(value.as_str(), "false" | "0") => {}
                (MountContextKind::Picked, _) => return Err(StarryError::InvalidInput),
                (_, "source") if state.source.is_none() && !value.is_empty() => {
                    state.source = Some(value);
                }
                (MountContextKind::Tmpfs, "size") if !value.is_empty() => {
                    state.tmpfs_size_limit = Some(parse_tmpfs_size(&value)?);
                }
                (MountContextKind::Tmpfs, "nr_inodes") if !value.is_empty() => {
                    state.unsupported_tmpfs_limits = true;
                }
                (MountContextKind::Tmpfs | MountContextKind::Ramfs, "mode") => {
                    state.root_mode = parse_devpts_mode(&value)?;
                }
                (MountContextKind::DevPts, "mode") => {
                    state.devpts_options.slave_mode = parse_devpts_mode(&value)?;
                }
                (MountContextKind::DevPts, "gid") => {
                    state.devpts_options.slave_gid =
                        Some(value.parse().map_err(|_| StarryError::InvalidInput)?);
                }
                (MountContextKind::DevPts, "ptmxmode") => {
                    state.devpts_options.ptmx_mode = parse_devpts_mode(&value)?;
                }
                _ => return Err(StarryError::InvalidInput),
            }
        }
        command if command == fsconfig_command::FSCONFIG_SET_FLAG as u32 => {
            if key.is_null() || !value.is_null() || aux != 0 {
                return Err(StarryError::InvalidInput);
            }
            match vm_load_string(current, key)?.as_str() {
                // Linux systemd deliberately falls back from tmpfs to ramfs
                // when the kernel cannot configure tmpfs with `noswap`.
                "noswap"
                    if context.kind == MountContextKind::Tmpfs && state.filesystem.is_none() =>
                {
                    return Err(StarryError::InvalidInput);
                }
                // A devpts filesystem context already denotes a fresh instance;
                // retain Linux's accepted option spelling without adding a
                // second instance-selection state.
                "newinstance"
                    if context.kind == MountContextKind::DevPts && state.filesystem.is_none() => {}
                "ro" => state.readonly = Some(true),
                "rw" => state.readonly = Some(false),
                _ => return Err(StarryError::InvalidInput),
            }
        }
        command if command == fsconfig_command::FSCONFIG_CMD_CREATE as u32 => {
            if !key.is_null() || !value.is_null() || aux != 0 || state.filesystem.is_some() {
                return Err(StarryError::InvalidInput);
            }
            if context.kind == MountContextKind::Tmpfs && state.unsupported_tmpfs_limits {
                return Err(StarryError::OperationNotSupported);
            }
            state.filesystem = Some(match context.kind {
                MountContextKind::Picked => return Err(StarryError::InvalidInput),
                #[cfg(feature = "ext4")]
                MountContextKind::Block { legacy } => {
                    let source = state.source.as_deref().ok_or(StarryError::InvalidInput)?;
                    open_ext_filesystem(source, state.readonly.unwrap_or(false), legacy)?
                }
                MountContextKind::Tmpfs => mounted_tmpfs(state.tmpfs_size_limit),
                MountContextKind::Ramfs => MemoryFs::new_ramfs(),
                MountContextKind::DevPts => {
                    new_devptsfs(DevPtsMount::NewInstance(state.devpts_options))
                }
            });
        }
        command if command == fsconfig_command::FSCONFIG_CMD_RECONFIGURE as u32 => {
            if !key.is_null() || !value.is_null() || aux != 0 || state.mounts.is_empty() {
                return Err(StarryError::InvalidInput);
            }
            if let Some(readonly) = state.readonly {
                for mountpoint in &state.mounts {
                    if !readonly && mountpoint.is_filesystem_readonly() {
                        return Err(StarryError::ReadOnlyFilesystem);
                    }
                    mountpoint.set_readonly(readonly);
                }
                state.readonly = None;
            }
        }
        _ => return Err(StarryError::OperationNotSupported),
    }
    Ok(0)
}

pub fn sys_fsmount(
    current: &crate::task::UserTaskRef,
    fs_fd: i32,
    flags: u32,
    mount_attributes: u32,
) -> crate::StarryResult<isize> {
    if flags & !FSMOUNT_CLOEXEC != 0 || mount_attributes & !SUPPORTED_FSMOUNT_ATTRIBUTES != 0 {
        return Err(StarryError::InvalidInput);
    }
    if !current.as_thread().cred().has_cap_sys_admin() {
        return Err(crate::StarryError::OperationNotPermitted);
    }

    let context = MountContext::from_fd(fs_fd)?;
    let mut state = context.state.lock();
    let filesystem = state
        .filesystem
        .as_ref()
        .ok_or(StarryError::InvalidInput)?
        .clone();
    let mountpoint =
        Mountpoint::new_root_with_source(&filesystem, state.source.as_deref().unwrap_or("none"));
    let root = mountpoint.root_location();
    if matches!(
        context.kind,
        MountContextKind::Tmpfs | MountContextKind::Ramfs
    ) {
        root.update_metadata(MetadataUpdate {
            mode: Some(state.root_mode),
            ..Default::default()
        })?;
    }
    let attributes = MountAttr {
        attr_set: mount_attributes as u64,
        attr_clr: 0,
        propagation: 0,
        userns_fd: 0,
    };
    validate_mount_attributes(&attributes)?;
    mountpoint.set_readonly(state.readonly.unwrap_or(false));
    apply_mount_attributes(&mountpoint, &attributes);
    state.mounts.push(mountpoint);

    Directory::new_detached_mount(root, O_PATH)
        .add_to_fd_table(flags & FSMOUNT_CLOEXEC != 0)
        .map(|fd| fd as isize)
}

pub fn sys_move_mount(
    current: &crate::task::UserTaskRef,
    from_dirfd: i32,
    from_path: *const c_char,
    to_dirfd: i32,
    to_path: *const c_char,
    flags: u32,
) -> crate::StarryResult<isize> {
    if flags
        & !(MOVE_MOUNT_F_EMPTY_PATH
            | MOVE_MOUNT_F_SYMLINKS
            | MOVE_MOUNT_F_AUTOMOUNTS
            | MOVE_MOUNT_T_EMPTY_PATH
            | MOVE_MOUNT_T_SYMLINKS
            | MOVE_MOUNT_T_AUTOMOUNTS)
        != 0
    {
        return Err(StarryError::InvalidInput);
    }
    if !current.as_thread().cred().has_cap_sys_admin() {
        return Err(StarryError::OperationNotPermitted);
    }
    let lookup = |empty, symlink| {
        let mut mode = 0;
        if flags & empty != 0 {
            mode |= AT_EMPTY_PATH;
        }
        if flags & symlink == 0 {
            mode |= AT_SYMLINK_NOFOLLOW;
        }
        mode
    };
    let from = vm_load_string(current, from_path)?;
    let source = mount_location(
        current,
        from_dirfd,
        &from,
        lookup(MOVE_MOUNT_F_EMPTY_PATH, MOVE_MOUNT_F_SYMLINKS),
    )?;
    let target = mount_location(
        current,
        to_dirfd,
        &vm_load_string(current, to_path)?,
        lookup(MOVE_MOUNT_T_EMPTY_PATH, MOVE_MOUNT_T_SYMLINKS),
    )?;
    let fs_context = ax_fs_ng::vfs::current_fs_context();
    let mount_namespace = fs_context.lock().mount_namespace().clone();
    let tree = mount_namespace.walk_tree();
    let visible = |loc: &axfs_ng_vfs::Location| {
        tree.iter()
            .any(|(_, _, mount)| Arc::ptr_eq(mount, loc.mountpoint()))
    };
    if !visible(&target) {
        return Err(StarryError::InvalidInput);
    }
    if visible(&source) {
        source.move_mount(&target)?;
    } else if from.is_empty()
        && source.is_root_of_mount()
        && Directory::from_fd(from_dirfd)?.is_detached_mount_handle()
    {
        source.mountpoint().attach_detached(&target)?;
    } else {
        return Err(StarryError::InvalidInput);
    }
    crate::file::notify_mount_namespace_changed(&mount_namespace);
    Ok(0)
}

/// Change VFS attributes on a mounted or detached tree root.
pub fn sys_mount_setattr(
    current: &crate::task::UserTaskRef,
    dirfd: i32,
    path: *const c_char,
    flags: u32,
    attributes: *const MountAttr,
    size: usize,
) -> StarryResult<isize> {
    // Linux reserves the all-zero request as a side-effect-free syscall
    // availability probe. util-linux uses it before choosing the new mount API.
    if flags == 0 && size == 0 {
        return Ok(0);
    }
    if size != MOUNT_ATTR_SIZE_VER0
        || flags & !(AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW | AT_NO_AUTOMOUNT) != 0
    {
        return Err(StarryError::InvalidInput);
    }
    if !current.as_thread().cred().has_cap_sys_admin() {
        return Err(crate::StarryError::OperationNotPermitted);
    }
    let attributes = attributes.vm_read(current)?;
    validate_mount_attributes(&attributes)?;
    let location = mount_location(current, dirfd, &vm_load_string(current, path)?, flags)?;
    if !location.is_root_of_mount() {
        return Err(StarryError::InvalidInput);
    }
    let fs_context = ax_fs_ng::vfs::current_fs_context();
    let mount_namespace = fs_context.lock().mount_namespace().clone();
    let is_visible = mount_namespace
        .walk_tree()
        .into_iter()
        .any(|(_, _, mountpoint)| Arc::ptr_eq(&mountpoint, location.mountpoint()));
    apply_mount_attributes(location.mountpoint(), &attributes);
    if is_visible {
        crate::file::notify_mount_namespace_changed(&mount_namespace);
    }
    Ok(0)
}

fn validate_mount_attributes(attributes: &MountAttr) -> StarryResult<()> {
    if attributes.propagation != 0
        || attributes.userns_fd != 0
        || attributes.attr_set & !SUPPORTED_MOUNT_SETATTR_ATTRIBUTES != 0
        || attributes.attr_clr & !SUPPORTED_MOUNT_SETATTR_ATTRIBUTES != 0
    {
        return Err(StarryError::InvalidInput);
    }

    let non_atime_attributes = !(MOUNT_ATTR__ATIME as u64);
    if attributes.attr_set & attributes.attr_clr & non_atime_attributes != 0 {
        return Err(StarryError::InvalidInput);
    }

    let requested_atime = attributes.attr_set & MOUNT_ATTR__ATIME as u64;
    if requested_atime != 0
        && requested_atime != MOUNT_ATTR_NOATIME as u64
        && requested_atime != MOUNT_ATTR_STRICTATIME as u64
    {
        return Err(StarryError::InvalidInput);
    }
    Ok(())
}

fn apply_mount_attributes(mountpoint: &Arc<Mountpoint>, attributes: &MountAttr) {
    if attributes.attr_set & MOUNT_ATTR_RDONLY as u64 != 0 {
        mountpoint.set_readonly(true);
    } else if attributes.attr_clr & MOUNT_ATTR_RDONLY as u64 != 0 {
        mountpoint.set_readonly(false);
    }

    let basic_attributes = (MOUNT_ATTR_NOSUID | MOUNT_ATTR_NODEV | MOUNT_ATTR_NOEXEC) as u64;
    let mut mount_flags = mountpoint.mount_flags();
    mount_flags |= (attributes.attr_set & basic_attributes) as u32;
    mount_flags &= !(attributes.attr_clr & basic_attributes) as u32;

    for (attribute, flag) in [
        (MOUNT_ATTR_NOSYMFOLLOW, MS_NOSYMFOLLOW),
        (MOUNT_ATTR_NODIRATIME, MS_NODIRATIME),
    ] {
        if attributes.attr_set & attribute as u64 != 0 {
            mount_flags |= flag as u32;
        } else if attributes.attr_clr & attribute as u64 != 0 {
            mount_flags &= !(flag as u32);
        }
    }
    if (attributes.attr_set | attributes.attr_clr) & MOUNT_ATTR__ATIME as u64 != 0 {
        mount_flags &= !(MS_NOATIME | MS_RELATIME | MS_STRICTATIME) as u32;
        match attributes.attr_set & MOUNT_ATTR__ATIME as u64 {
            value if value == MOUNT_ATTR_NOATIME as u64 => mount_flags |= MS_NOATIME as u32,
            value if value == MOUNT_ATTR_STRICTATIME as u64 => {
                mount_flags |= MS_STRICTATIME as u32;
            }
            _ => mount_flags |= MS_RELATIME as u32,
        }
    }
    mountpoint.set_mount_flags(mount_flags);
}

pub fn sys_mount(
    current: &crate::task::UserTaskRef,
    source: *const c_char,
    target: *const c_char,
    fs_type: *const c_char,
    flags: i32,
    data: *const c_void,
) -> StarryResult<isize> {
    let source = if source.is_null() {
        String::new()
    } else {
        vm_load_string(current, source)?
    };
    let target = vm_load_string(current, target)?;
    let fs_type = if fs_type.is_null() {
        String::new()
    } else {
        vm_load_string(current, fs_type)?
    };
    debug!("sys_mount <= source: {source:?}, target: {target:?}, fs_type: {fs_type:?}");

    if !current.as_thread().cred().has_cap_sys_admin() {
        return Err(crate::StarryError::OperationNotPermitted);
    }

    let fs_context = ax_fs_ng::vfs::current_fs_context();
    let mount_namespace = fs_context.lock().mount_namespace().clone();
    // Like do_mount(), select bind/remount before interpreting any
    // propagation bits supplied in the same mount(2) invocation.
    let propagation = if flags & (MS_BIND | MS_REMOUNT) == 0 {
        flags & PROPAGATION_FLAGS
    } else {
        0
    };

    if propagation.count_ones() > 1 {
        return Err(StarryError::InvalidInput);
    }

    if propagation != 0 {
        let allowed = propagation | MS_REC | MS_SILENT;
        if flags & !allowed != 0 {
            return Err(StarryError::InvalidInput);
        }

        let target = ax_fs_ng::vfs::current_fs_context().lock().resolve(target)?;
        if !target.is_root_of_mount() {
            return Err(StarryError::InvalidInput);
        }
        let mountpoint = target.mountpoint().clone();
        if (flags & MS_REC) != 0 {
            match propagation {
                MS_SHARED => mountpoint.set_shared_recursive(),
                MS_PRIVATE => mountpoint.set_private_recursive(),
                MS_SLAVE => mountpoint.set_slave_recursive(),
                MS_UNBINDABLE => mountpoint.set_unbindable_recursive(),
                _ => {}
            }
        } else {
            match propagation {
                MS_SHARED => mountpoint.set_shared(),
                MS_PRIVATE => mountpoint.set_private(),
                MS_SLAVE => mountpoint.set_slave(),
                MS_UNBINDABLE => mountpoint.set_unbindable(),
                _ => {}
            }
        }
        crate::file::notify_mount_namespace_changed(&mount_namespace);
        return Ok(0);
    }

    if (flags & MS_REMOUNT) != 0 {
        let target = ax_fs_ng::vfs::current_fs_context().lock().resolve(target)?;
        if !target.is_root_of_mount() {
            return Err(StarryError::InvalidInput);
        }
        if flags & MS_BIND == 0
            && flags & MS_RDONLY != 0
            && !target.is_readonly()
            && has_writable_open(target.mountpoint())
        {
            return Err(StarryError::ResourceBusy);
        }
        // Reconfigure the same backend before publishing VFS write access.
        // Physical read-only devices and conflicting owners leave flags intact.
        if flags & MS_BIND == 0 && flags & MS_RDONLY == 0 {
            target.filesystem().remount_read_write()?;
        }
        let mp = target.mountpoint();
        if flags & MS_BIND == 0 {
            mp.set_filesystem_readonly(flags & MS_RDONLY != 0);
        }
        mp.set_readonly((flags & MS_RDONLY) != 0);
        mp.set_mount_flags((flags & MOUNT_OPTION_FLAGS) as u32);
        crate::file::notify_mount_namespace_changed(&mount_namespace);
        return Ok(0);
    }

    if (flags & MS_MOVE) != 0 {
        let ctx = fs_context.lock();
        let source = ctx.resolve(source)?;
        let target = ctx.resolve(target)?;
        source.move_mount(&target)?;
        drop(ctx);
        crate::file::notify_mount_namespace_changed(&mount_namespace);
        return Ok(0);
    }

    if (flags & MS_BIND) != 0 {
        let ctx = fs_context.lock();
        let source = ctx.resolve(source)?;
        let target = ctx.resolve(target)?;
        target.bind_mount(&source, (flags & MS_REC) != 0)?;
        drop(ctx);
        crate::file::notify_mount_namespace_changed(&mount_namespace);
        return Ok(0);
    }

    if fs_type.is_empty() {
        return Err(StarryError::InvalidInput);
    }
    match fs_type.as_str() {
        "proc" | "mqueue" => {
            let fs = if fs_type == "mqueue" {
                let ns = current.as_thread().proc_data.namespace_snapshot();
                crate::pseudofs::mqueue::new_mqueuefs(&ns.ipc_ns)
            } else {
                crate::pseudofs::proc::new_procfs(current.as_thread().active_pid_namespace())
            };
            let target = ax_fs_ng::vfs::current_fs_context().lock().resolve(target)?;
            if flags & MS_RDONLY != 0 {
                fs.set_readonly(true);
            }
            let mp = target.mount_with_source(&fs, mount_source(&source))?;
            if (flags & MS_RDONLY) != 0 {
                mp.set_readonly(true);
            }
            mp.set_mount_flags((flags & MOUNT_OPTION_FLAGS) as u32);
        }
        "sysfs" | "devtmpfs" | "tmpfs" => {
            let fs = if fs_type == "tmpfs" {
                let mut limit = None;
                let mut mode = NodePermission::from_bits_truncate(0o1777);
                let cred = current.as_thread().cred();
                let (mut uid, mut gid) = (cred.fsuid, cred.fsgid);
                if !data.is_null() {
                    let options = vm_load_string(current, data.cast())?;
                    let ns = current
                        .as_thread()
                        .proc_data
                        .namespace_snapshot()
                        .user_ns
                        .clone();
                    for option in options.split(',') {
                        let Some((name, value)) = option.split_once('=') else {
                            continue;
                        };
                        match name {
                            "size" => {
                                limit = Some(if value == "0" {
                                    0
                                } else {
                                    parse_tmpfs_size(value)?
                                })
                            }
                            "mode" => mode = parse_devpts_mode(value)?,
                            "uid" | "gid" => {
                                let id = value
                                    .parse::<u32>()
                                    .map_err(|_| StarryError::InvalidInput)?;
                                let map = ns.lock_irqsave().map(name == "gid");
                                if name == "uid" {
                                    uid = map.global(id)?;
                                } else {
                                    gid = map.global(id)?;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                let fs = mounted_tmpfs(limit);
                fs.root_dir().update_metadata(MetadataUpdate {
                    mode: Some(mode),
                    owner: Some((uid, gid)),
                    ..Default::default()
                })?;
                fs
            } else {
                MemoryFs::new()
            };
            let target = ax_fs_ng::vfs::current_fs_context().lock().resolve(target)?;
            if flags & MS_RDONLY != 0 {
                fs.set_readonly(true);
            }
            let mp = target.mount_with_source(&fs, mount_source(&source))?;
            if (flags & MS_RDONLY) != 0 {
                mp.set_readonly(true);
            }
            mp.set_mount_flags((flags & MOUNT_OPTION_FLAGS) as u32);
        }
        "ramfs" => {
            // Linux registers ramfs as a separate nodev filesystem and exposes
            // RAMFS_MAGIC through statfs. It shares the in-memory inode/data
            // machinery here, but must not inherit tmpfs's visible identity.
            let fs = MemoryFs::new_ramfs();
            let target = ax_fs_ng::vfs::current_fs_context().lock().resolve(target)?;
            if flags & MS_RDONLY != 0 {
                fs.set_readonly(true);
            }
            let mp = target.mount_with_source(&fs, mount_source(&source))?;
            if (flags & MS_RDONLY) != 0 {
                mp.set_readonly(true);
            }
            mp.set_mount_flags((flags & MOUNT_OPTION_FLAGS) as u32);
        }
        "devpts" => {
            let fs = new_devptsfs(parse_devpts_options(current, data)?);
            let target = ax_fs_ng::vfs::current_fs_context().lock().resolve(target)?;
            if flags & MS_RDONLY != 0 {
                fs.set_readonly(true);
            }
            let mp = target.mount(&fs)?;
            if (flags & MS_RDONLY) != 0 {
                mp.set_readonly(true);
            }
            mp.set_mount_flags((flags & MOUNT_OPTION_FLAGS) as u32);
        }
        "cgroup" => {
            let options = if data.is_null() {
                String::new()
            } else {
                vm_load_string(current, data.cast())?
            };
            let target = fs_context.lock().resolve(target)?;
            let fs = crate::pseudofs::cgroup_v1::mount(&options)?;
            let mp = target.mount_with_source(&fs, mount_source(&source))?;
            mp.set_readonly(flags & MS_RDONLY != 0);
            mp.set_mount_flags((flags & MOUNT_OPTION_FLAGS) as u32);
        }
        "cgroup2" => {
            let (cgroup_root, cgroup_root_pin) = {
                let task = current;
                let nsproxy = task.as_thread().proc_data.namespace_snapshot();
                let namespace = nsproxy.cgroup_ns.lock_irqsave();
                (namespace.root(), namespace.pin_root())
            };
            let fs = crate::pseudofs::cgroup::new_cgroup2fs(cgroup_root);
            let target = ax_fs_ng::vfs::current_fs_context().lock().resolve(target)?;
            if flags & MS_RDONLY != 0 {
                fs.set_readonly(true);
            }
            let mp = target.mount_with_source(&fs, mount_source(&source))?;
            mp.set_lifetime_guard(Arc::new(cgroup_root_pin));
            if (flags & MS_RDONLY) != 0 {
                mp.set_readonly(true);
            }
            mp.set_mount_flags((flags & MOUNT_OPTION_FLAGS) as u32);
        }
        #[cfg(feature = "ext4")]
        "ext2" | "ext4" => {
            let target_location = ax_fs_ng::vfs::current_fs_context().lock().resolve(target)?;
            let readonly = flags & MS_RDONLY != 0;
            let fs = open_ext_filesystem(&source, readonly, fs_type == "ext2")?;
            if target_location.is_root_of_mount() && target_location.entry().ptr_eq(&fs.root_dir())
            {
                return Err(StarryError::ResourceBusy);
            }
            let mount = target_location.mount_with_source(&fs, &source)?;
            mount.set_readonly(readonly || fs.is_readonly());
            mount.set_mount_flags((flags & MOUNT_OPTION_FLAGS) as u32);
        }
        "overlay" => {
            let (lower_paths, upper_path, work_path) = parse_overlay_options(current, data)?;
            let fs_context = ax_fs_ng::vfs::current_fs_context();
            let ctx = fs_context.lock();
            let mut lower_dirs = Vec::new();
            for lower in lower_paths {
                lower_dirs.push(ctx.resolve(lower)?);
            }
            let upper_dir = upper_path.map(|path| ctx.resolve(path)).transpose()?;
            let work_dir = work_path.map(|path| ctx.resolve(path)).transpose()?;
            let readonly = upper_dir.is_none();
            let fs = crate::pseudofs::overlay::new_overlayfs(OverlayOptions {
                lower_dirs,
                upper_dir,
                work_dir,
            })?;
            let target = ctx.resolve(target)?;
            if readonly || flags & MS_RDONLY != 0 {
                fs.set_readonly(true);
            }
            let mp = target.mount_with_source(&fs, mount_source(&source))?;
            mp.set_mount_flags((flags & MOUNT_OPTION_FLAGS) as u32);
        }
        _ => return Err(StarryError::NoSuchDevice),
    }

    crate::file::notify_mount_namespace_changed(&mount_namespace);
    Ok(0)
}

fn mount_source(source: &str) -> &str {
    if source.is_empty() { "none" } else { source }
}

#[cfg(feature = "ext4")]
struct LoopMountLease(Arc<dyn crate::pseudofs::DeviceOps>);

#[cfg(feature = "ext4")]
impl Drop for LoopMountLease {
    fn drop(&mut self) {
        self.0.close(false);
    }
}

#[cfg(feature = "ext4")]
fn open_ext_filesystem(source: &str, readonly: bool, legacy: bool) -> StarryResult<Filesystem> {
    use ax_fs_ng::vfs::{FileBackend, new_filesystem_from_file};
    use axfs_ng_vfs::NodeType;

    use crate::pseudofs::{Device, dev::r#loop::LoopDevice};

    if source.is_empty() {
        return Err(StarryError::InvalidInput);
    }
    let source_location = ax_fs_ng::vfs::current_fs_context().lock().resolve(source)?;
    if source_location.metadata()?.node_type != NodeType::BlockDevice {
        return Err(Errno::ENOTBLK.into());
    }
    let device = source_location.entry().downcast::<Device>()?;
    // rsext4 can read and write the legacy direct/indirect layout. Do
    // not allow ext4-only formats to bypass the ext2 feature checks.
    if legacy {
        let mut sb = [0u8; 104];
        let len = FileBackend::Direct(source_location.clone()).read_at(&mut sb[..], 1024)?;
        if len != sb.len()
            || sb[56..58] != [0x53, 0xef]
            || u32::from_le_bytes(sb[96..100].try_into().unwrap()) & !2 != 0
            || (!readonly && u32::from_le_bytes(sb[100..104].try_into().unwrap()) & !7 != 0)
        {
            return Err(StarryError::InvalidInput);
        }
    }
    if let Some(physical) = device
        .inner()
        .as_any()
        .downcast_ref::<crate::pseudofs::dev::PhysicalBlock>()
    {
        if !readonly && physical.0.handle.device_info().read_only {
            return Err(StarryError::PermissionDenied);
        }
        let fs = ax_fs_ng::vfs::new_filesystem_from_handle(
            physical.0.handle.clone(),
            &physical.0.descriptor,
            readonly,
        )?;
        if fs.name() != "ext4" {
            return Err(StarryError::NoSuchDevice);
        }
        return Ok(fs);
    }
    let loop_device = device
        .inner()
        .as_any()
        .downcast_ref::<LoopDevice>()
        .ok_or(StarryError::NoSuchDevice)?;
    device.inner().open(false)?;
    let lease = LoopMountLease(device.inner().clone());
    let device_readonly = loop_device.is_read_only()?;
    if !readonly && device_readonly {
        return Err(StarryError::ReadOnlyFilesystem);
    }
    // The filesystem owns the lease, including across lazy detach and open files.
    // No filesystem-context lock is held during superblock or backing-file I/O.
    let fs = loop_device.mounted_filesystem(readonly, || {
        new_filesystem_from_file(
            FileBackend::Direct(source_location),
            readonly,
            device_readonly,
            lease,
        )
    })?;
    Ok(fs)
}

pub fn sys_umount2(
    current: &crate::task::UserTaskRef,
    target: *const c_char,
    flags: i32,
) -> crate::StarryResult<isize> {
    let target = vm_load_string(current, target)?;
    debug!("sys_umount2 <= target: {target:?}, flags: {flags:#x}");

    if (flags & !VALID_UMOUNT_FLAGS) != 0 {
        return Err(StarryError::InvalidInput);
    }

    if (flags & MNT_EXPIRE) != 0 && (flags & (MNT_FORCE | MNT_DETACH)) != 0 {
        return Err(StarryError::InvalidInput);
    }

    if target.is_empty() {
        return Err(StarryError::NotFound);
    }

    let fs_context = ax_fs_ng::vfs::current_fs_context();
    let mount_namespace = fs_context.lock().mount_namespace().clone();
    let target = if (flags & UMOUNT_NOFOLLOW) != 0 {
        fs_context.lock().resolve_no_follow(target)?
    } else {
        fs_context.lock().resolve(target)?
    };

    if !current.as_thread().cred().has_cap_sys_admin() {
        return Err(crate::StarryError::OperationNotPermitted);
    }

    // Linux umount2 returns EINVAL for paths that are not mount points.
    if !target.is_root_of_mount() {
        return Err(StarryError::InvalidInput);
    }

    if (flags & MNT_EXPIRE) != 0 && !target.mountpoint().mark_expired() {
        return Err(StarryError::from(Errno::EAGAIN));
    }

    if (flags & MNT_DETACH) != 0 {
        target.detach_mount()?;
        crate::file::notify_mount_namespace_changed(&mount_namespace);
        return Ok(0);
    }

    let plan = target
        .mountpoint()
        .plan_unmount(axfs_ng_vfs::UnmountKind::Normal)?;
    if plan.targets().any(is_mount_busy) {
        return Err(StarryError::from(Errno::EBUSY));
    }

    // Flush this filesystem's closed-file cache before its own flush. An
    // unrelated filesystem's busy mapping must not reject this unmount.
    ax_fs_ng::file::sync_filesystem_cached_files(target.filesystem())?;

    if plan.targets().any(is_mount_busy) {
        return Err(StarryError::from(Errno::EBUSY));
    }
    target.commit_unmount(plan)?;
    if !target.mountpoint().filesystem_has_mounts() {
        crate::file::inotify::unmounted(target.mountpoint().filesystem_id());
    }
    crate::file::notify_mount_namespace_changed(&mount_namespace);

    Ok(0)
}

pub fn sys_pivot_root(
    current: &crate::task::UserTaskRef,
    new_root: *const c_char,
    put_old: *const c_char,
) -> crate::StarryResult<isize> {
    let new_root = vm_load_string(current, new_root)?;
    let put_old = vm_load_string(current, put_old)?;
    debug!(
        "sys_pivot_root <= new_root: {:?}, put_old: {:?}",
        new_root, put_old
    );

    if !current.as_thread().cred().has_cap_sys_admin() {
        return Err(crate::StarryError::OperationNotPermitted);
    }

    let fs_context = ax_fs_ng::vfs::current_fs_context();
    let mut ctx = fs_context.lock();

    // The caller's current root must itself be a mount point (Linux
    // EINVAL if e.g. the process chroot'd into a subdirectory).
    if !ctx.root_dir().is_root_of_mount() {
        return Err(StarryError::InvalidInput);
    }

    // Resolve both paths before checking their VFS relationship. Linux permits
    // callers to enter new_root and use pivot_root(".", "old").
    let new_root_loc = ctx.resolve(&new_root)?;
    new_root_loc.check_is_dir()?;
    let put_old_loc = ctx.resolve(&put_old)?;
    put_old_loc.check_is_dir()?;

    if Arc::ptr_eq(new_root_loc.mountpoint(), ctx.root_dir().mountpoint())
        || Arc::ptr_eq(put_old_loc.mountpoint(), ctx.root_dir().mountpoint())
    {
        return Err(StarryError::ResourceBusy);
    }
    if !put_old_loc.is_descendant_of(&new_root_loc) {
        return Err(StarryError::InvalidInput);
    }

    // `pivot_root` rearranges mounts rather than arbitrary directories.
    if new_root_loc.is_root()
        || !new_root_loc.is_root_of_mount()
        || new_root_loc.ptr_eq(ctx.root_dir())
    {
        warn!(
            "sys_pivot_root: new_root {:?} is not a distinct non-global mount root",
            new_root
        );
        return Err(StarryError::InvalidInput);
    }

    // Capture the old root Location BEFORE the pivot, so that we can
    // propagate the change to every other task afterwards (Linux
    // chroot_fs_refs semantics).  We save the full Location (mountpoint +
    // dentry) rather than just the mountpoint, so that tasks chroot'd
    // into a subdirectory of the old root are not incorrectly updated.
    let old_root = ctx.root_dir().clone();
    let mount_namespace = ctx.mount_namespace().clone();

    // Perform pivot: swap the root mount (updates this task's FsContext).
    ctx.pivot_root(new_root_loc, put_old_loc)?;

    let new_root_loc = ctx.root_dir().clone();
    drop(ctx); // Release this task's lock before touching others.

    // Propagate root / cwd to all other tasks whose root_dir or current_dir
    // exactly matches the old root Location — mirroring Linux
    // chroot_fs_refs() in fs/namespace.c.
    ax_fs_ng::vfs::FsContext::propagate_pivot_root(&mount_namespace, &old_root, &new_root_loc);
    crate::file::notify_mount_namespace_changed(&mount_namespace);

    Ok(0)
}
