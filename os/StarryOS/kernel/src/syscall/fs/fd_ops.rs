use alloc::{format, string::ToString, sync::Arc, vec::Vec};
use core::{
    ffi::{c_char, c_int},
    mem::size_of,
    ops::DerefMut,
};

use ax_fs_ng::vfs::{FS_CONTEXT, FileBackend, MountNamespace, OpenOptions, OpenResult};
use ax_memory_addr::PAGE_SIZE_4K;
use axfs_ng_vfs::{DirEntry, FileNode, Location, NodeType, Reference, VfsError};
use bitflags::bitflags;
use linux_raw_sys::general::*;

use super::mutation_credentials;
use crate::{
    StarryError, StarryResult,
    file::{
        Directory, FD_TABLE, File, FileDescriptor, FileLike, MountTableFile, NsFd, Pipe,
        add_file_like, close_file_like, get_file_like, memfd::Memfd, with_fs,
    },
    mm::{VmMutPtr, VmPtr, vm_load, vm_load_path_string},
    pseudofs::{Device, dev::tty},
    sync::RawSpinRwLock,
    task::{
        TgidNumber, TidNumber, current_pid_view, get_user_process_data_by_number,
        get_user_task_by_number,
    },
};

/// Convert open flags to [`OpenOptions`].
fn flags_to_options(flags: c_int, mode: __kernel_mode_t, (uid, gid): (u32, u32)) -> OpenOptions {
    let flags = flags as u32;
    let mut options = OpenOptions::new();
    options
        .mode(mode)
        .user(uid, gid)
        .no_atime(flags & O_NOATIME != 0)
        .nonblocking(flags & O_NONBLOCK != 0);
    match flags & 0b11 {
        O_RDONLY => options.read(true),
        O_WRONLY => options.write(true),
        _ => options.read(true).write(true),
    };
    if flags & O_APPEND != 0 {
        options.append(true);
    }
    if flags & O_TRUNC != 0 {
        options.truncate(true);
    }
    if flags & O_CREAT != 0 {
        options.create(true);
    }
    // O_EXCL only makes sense with O_CREAT (POSIX). Without O_CREAT, Linux
    // ignores O_EXCL for existing files — busybox blkdiscard opens block
    // devices with O_RDWR|O_EXCL (no O_CREAT).
    if flags & O_EXCL != 0 && flags & O_CREAT != 0 {
        options.create_new(true);
    }
    if flags & O_DIRECTORY != 0 {
        options.directory(true);
    }
    if flags & O_NOFOLLOW != 0 {
        options.no_follow(true);
    }
    if flags & O_DIRECT != 0 {
        options.direct(true);
    }
    // O_PATH must be applied LAST and override conflicting flags: man 2 open
    // "When O_PATH is specified in flags, flag bits other than O_CLOEXEC,
    //  O_DIRECTORY, and O_NOFOLLOW are ignored."
    // Fixes bug-open-path-honors-excl / -path-creat-creates /
    //       -path-dir-write-eisdir / -path-sym-write-enoent.
    if flags & O_PATH != 0 {
        options.path(true);
        // O_PATH: drop access mode (no I/O), drop create/excl/trunc/append
        options.read(true).write(false);
        options
            .create(false)
            .create_new(false)
            .truncate(false)
            .append(false);
    }
    options
}

fn add_to_fd(
    current: &crate::task::UserTaskRef,
    result: OpenResult,
    flags: u32,
    mount_table_namespace: Option<Arc<MountNamespace>>,
) -> StarryResult<i32> {
    let mut controlling_terminal = None;
    let f: Arc<dyn FileLike> = match result {
        OpenResult::File(mut file) => {
            if flags & O_PATH != 0 {
                return add_file_like(Arc::new(File::new(file, flags)), flags & O_CLOEXEC != 0);
            }
            if let Ok(simple) = file.location().entry().downcast::<crate::pseudofs::SimpleFile>()
                && let Some(queue) = simple.message_queue()
            {
                let desc = crate::ipc::mqueue::MqDescriptor::new(queue, flags);
                return add_file_like(Arc::new(desc), flags & O_CLOEXEC != 0);
            }
            if file.location().node_type() == NodeType::Fifo {
                let reservation = crate::file::FileDescriptorReservation::new()?;
                let pipe = Pipe::open_fifo(current, file, flags)?;
                let fd = reservation.fd();
                reservation.install(crate::file::FileDescriptor {
                    inner: Arc::new(pipe),
                    cloexec: flags & O_CLOEXEC != 0,
                });
                return Ok(fd);
            }
            if flags & O_ACCMODE != O_RDONLY
                && let Some(loc) =
                    crate::pseudofs::cgroup::bind_procs_opener(current, file.location())
            {
                file = ax_fs_ng::vfs::File::new(FileBackend::Direct(loc), file.flags());
            }
            // /dev/xx handling
            if let Ok(device) = file.location().entry().downcast::<Device>() {
                let inner = device.inner().as_any();
                #[cfg(feature = "uvc")]
                if crate::pseudofs::dev::video::is_video_device(inner) {
                    let wrapped = crate::pseudofs::dev::video::open_video_file(inner, file, flags)?;
                    if flags & O_NONBLOCK != 0 {
                        wrapped.set_nonblocking(true)?;
                    }
                    return add_file_like(wrapped, flags & O_CLOEXEC != 0);
                }
                if crate::pseudofs::usbfs::is_usbfs_device(inner) {
                    let wrapped = crate::pseudofs::usbfs::open_usbfs_file(inner, file, flags)?;
                    if flags & O_NONBLOCK != 0 {
                        wrapped.set_nonblocking(true)?;
                    }
                    return add_file_like(wrapped, flags & O_CLOEXEC != 0);
                }
                if crate::pseudofs::dev::card0::is_card0_device(inner) {
                    let wrapped = crate::pseudofs::dev::card0::open_card0_file(inner, file, flags)?;
                    if flags & O_NONBLOCK != 0 {
                        wrapped.set_nonblocking(true)?;
                    }
                    return add_file_like(wrapped, flags & O_CLOEXEC != 0);
                }
                #[cfg(feature = "rknpu")]
                if crate::pseudofs::dev::card1::is_card1_device(inner) {
                    let wrapped = crate::pseudofs::dev::card1::open_card1_file(file, flags)?;
                    if flags & O_NONBLOCK != 0 {
                        wrapped.set_nonblocking(true)?;
                    }
                    return add_file_like(wrapped, flags & O_CLOEXEC != 0);
                }
                // `/dev/rga` is served by a per-open `RgaFile` holding this open's handle/
                // request session; `dup`/`fork` share its Arc and it is freed at last close.
                #[cfg(feature = "rga")]
                if crate::pseudofs::dev::rga::is_rga_device(inner) {
                    let wrapped = crate::pseudofs::dev::rga::open_rga_file(file, flags)?;
                    if flags & O_NONBLOCK != 0 {
                        wrapped.set_nonblocking(true)?;
                    }
                    return add_file_like(wrapped, flags & O_CLOEXEC != 0);
                }
                if let Some(ptmx) = inner.downcast_ref::<tty::Ptmx>() {
                    // Opening /dev/ptmx creates a new pseudo-terminal
                    let (master, pty_number) = ptmx.create_pty()?;
                    // TODO: this is cursed
                    let pts = ax_fs_ng::vfs::current_fs_context()
                        .lock()
                        .resolve("/dev/pts")?;
                    let entry = DirEntry::new_file(
                        FileNode::new(master),
                        NodeType::CharacterDevice,
                        Reference::new(Some(pts.entry().clone()), pty_number.to_string()),
                    );
                    let loc = Location::new(file.location().mountpoint().clone(), entry);
                    file = ax_fs_ng::vfs::File::new(FileBackend::Direct(loc), file.flags());
                } else if inner.is::<tty::CurrentTty>() {
                    // Linux tty_open_current_tty() reports ENXIO when there is none.
                    let term = current
                        .as_thread()
                        .proc_data
                        .controlling_terminal()
                        .ok_or(StarryError::NoSuchDeviceOrAddress)?;
                    let target = tty::terminal_device(term.as_ref()).ok_or_else(|| {
                        warn!("unknown controlling terminal type for /dev/tty");
                        StarryError::BadState
                    })?;
                    let loc = match target {
                        tty::TerminalDevice::Location(location) => location,
                        tty::TerminalDevice::Path(path) => {
                            ax_fs_ng::vfs::current_fs_context().lock().resolve(&path)?
                        }
                    };
                    file = ax_fs_ng::vfs::File::new(FileBackend::Direct(loc), file.flags());
                }
            }
            // Pair one final device open with the last close of the shared file.
            if let Ok(device) = file.location().entry().downcast::<Device>() {
                device.inner().open(flags & O_EXCL != 0)?;
                if flags & O_NOCTTY == 0 && flags & O_ACCMODE != O_WRONLY {
                    controlling_terminal = Some(file.location().clone());
                }
            }
            let file = Arc::new(File::new(file, flags));
            if let Some(namespace) = mount_table_namespace {
                MountTableFile::new(file, &namespace)
            } else {
                file
            }
        }
        OpenResult::Dir(dir) => Arc::new(Directory::new(dir, flags)),
    };
    if flags & O_NONBLOCK != 0 {
        f.set_nonblocking(true)?;
    }
    let fd = add_file_like(f, flags & O_CLOEXEC != 0)?;
    // Linux reserves the descriptor before tty_open() makes the terminal the
    // caller's, so an open refused for want of one changes no session.
    if let Some(location) = controlling_terminal {
        tty::set_controlling_terminal_on_open(current, &location);
    }
    Ok(fd)
}

fn mount_table_namespace(
    current: &crate::task::UserTaskRef,
    result: &OpenResult,
) -> Option<Arc<MountNamespace>> {
    let OpenResult::File(file) = result else {
        return None;
    };
    let path = file.location().absolute_path().ok()?.to_string();
    let components: Vec<_> = path.trim_start_matches('/').split('/').collect();
    let tid = match components.as_slice() {
        ["proc", "mountinfo" | "mounts"] | ["proc", "self", "mountinfo" | "mounts"] => {
            TidNumber::from(
                current_pid_view()
                    .visible_process_number(&current.as_thread().proc_data.identity())?
                    .pid_number(),
            )
        }
        ["proc", pid, "mountinfo" | "mounts"] => {
            TidNumber::try_from(pid.parse::<u32>().ok()?).ok()?
        }
        ["proc", _, "task", tid, "mountinfo" | "mounts"] => {
            TidNumber::try_from(tid.parse::<u32>().ok()?).ok()?
        }
        _ => return None,
    };

    let task = get_user_task_by_number(tid).ok()?;
    let fs_context = task.as_thread().clone_scope_item(&FS_CONTEXT)?;
    Some(fs_context.lock().mount_namespace().clone())
}

pub(super) fn self_fd_number(path: &str) -> Option<c_int> {
    ["/proc/self/fd/", "/dev/fd/"]
        .into_iter()
        .find_map(|prefix| path.strip_prefix(prefix))?
        .parse()
        .ok()
}

/// Reopens anonymous pipe endpoints reached through the current process's
/// descriptor namespace.
///
/// Procfs represents pipe links as `pipe:[inode]`, which is descriptive rather
/// than a pathname that the regular VFS resolver can follow. Linux handles
/// these entries as procfs magic links and creates a new file description for
/// the same pipe endpoint. Keep ordinary filesystem-backed descriptors on the
/// normal resolver path so reopening them still applies pathname permissions
/// and filesystem open semantics.
fn try_reopen_self_pipe(path: &str, flags: u32) -> Option<StarryResult<isize>> {
    let fd = self_fd_number(path)?;
    let file = match get_file_like(fd) {
        Ok(file) => file,
        Err(_) => return Some(Err(StarryError::NotFound)),
    };
    let pipe = file.downcast_ref::<Pipe>()?;

    if pipe.named_file().is_some() {
        return None;
    }
    let requested_access = flags & O_ACCMODE;
    let expected_access = if pipe.is_read() { O_RDONLY } else { O_WRONLY };
    if requested_access != expected_access {
        return Some(Err(StarryError::PermissionDenied));
    }

    let pipe = Arc::new(pipe.reopen(flags & O_NONBLOCK != 0));
    Some(add_file_like(pipe, flags & O_CLOEXEC != 0).map(|fd| fd as isize))
}

/// Reopens a filesystem-backed file through `/proc/self/fd/<n>`.
///
/// Proc fd entries are magic links to the referenced inode, not ordinary
/// pathname symlinks. Reopening must therefore keep working after unlink or
/// mount-tree changes make the file's former pathname unresolvable.
fn try_reopen_self_file(
    current: &crate::task::UserTaskRef,
    path: &str,
    flags: u32,
) -> Option<StarryResult<isize>> {
    if flags & O_NOFOLLOW != 0 {
        return None;
    }

    let fd = self_fd_number(path)?;
    let file_like = match get_file_like(fd) {
        Ok(file) => file,
        Err(_) => return Some(Err(StarryError::NotFound)),
    };
    let memfd = Memfd::from_fd(fd).ok();
    let file = file_like
        .downcast_ref::<File>()
        .or_else(|| {
            file_like
                .downcast_ref::<Memfd>()
                .map(|m| m.inner().as_ref())
        })
        .or_else(|| {
            file_like
                .downcast_ref::<Pipe>()?
                .named_file()
                .map(Arc::as_ref)
        })?;
    let location = file.inner().location();
    if !matches!(location.node_type(), NodeType::RegularFile | NodeType::Fifo) {
        return None;
    }

    let cred = current.as_thread().cred();
    let mutation_cred = mutation_credentials(&cred);
    let mut options = flags_to_options(flags as i32, 0, (cred.fsuid, cred.fsgid));
    let truncate = memfd.filter(|_| flags & (O_TRUNC | O_PATH) == O_TRUNC);
    if truncate.is_some() {
        options.truncate(false);
    }
    Some((|| {
        let result = options.open_loc_with_credentials(location.clone(), &mutation_cred)?;
        if let Some(memfd) = truncate {
            memfd.set_len_sealed(0)?;
        }
        notify_open(&result, flags, false);
        add_to_fd(current, result, flags, None).map(|fd| fd as isize)
    })())
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::AnyBitPattern)]
pub struct OpenHow {
    flags: u64,
    mode: u64,
    resolve: u64,
}

const OPENAT2_VALID_RESOLVE: u64 = (RESOLVE_NO_XDEV
    | RESOLVE_NO_MAGICLINKS
    | RESOLVE_NO_SYMLINKS
    | RESOLVE_BENEATH
    | RESOLVE_IN_ROOT
    | RESOLVE_CACHED) as u64;

const OPENAT2_VALID_FLAGS: u64 = (O_ACCMODE
    | O_CREAT
    | O_EXCL
    | O_NOCTTY
    | O_TRUNC
    | O_APPEND
    | O_NONBLOCK
    | O_DSYNC
    | O_DIRECT
    | O_LARGEFILE
    | O_DIRECTORY
    | O_NOFOLLOW
    | O_NOATIME
    | O_CLOEXEC
    | O_SYNC
    | O_PATH
    | O_TMPFILE) as u64;

fn openat2_check_extra_bytes(
    current: &crate::task::UserTaskRef,
    how: *const OpenHow,
    size: usize,
) -> crate::StarryResult<()> {
    let base_size = size_of::<OpenHow>();
    if size <= base_size {
        return Ok(());
    }

    let extra = vm_load(
        current,
        unsafe { (how as *const u8).add(base_size) },
        size - base_size,
    )?;
    if extra.iter().any(|byte| *byte != 0) {
        return Err(StarryError::ArgumentListTooLong);
    }
    Ok(())
}

/// Resolve the namespace once for both stat and open.
pub(super) fn lookup_nsfd(
    current: &crate::task::UserTaskRef,
    path: &str,
) -> Option<crate::StarryResult<NsFd>> {
    // Must be of the form /proc/<pid>/ns/<type>
    if !path.starts_with("/proc/") {
        return None;
    }
    let rest = path.strip_prefix("/proc/")?;
    let (pid_str, ns_type_str) = rest.split_once("/ns/")?;
    if pid_str.is_empty() || ns_type_str.is_empty() {
        return None;
    }
    // Reject paths with extra components, e.g. /proc/1/ns/uts/extra
    if ns_type_str.contains('/') {
        return None;
    }

    let tgid = if pid_str == "self" {
        current_pid_view().visible_process_number(&current.as_thread().proc_data.identity())?
    } else {
        TgidNumber::try_from(pid_str.parse::<u32>().ok()?).ok()?
    };

    let proc_data = match get_user_process_data_by_number(tgid) {
        Ok(p) => p,
        Err(_) => return Some(Err(StarryError::NotFound)),
    };

    let mnt_fs_ns = if ns_type_str == "mnt" {
        let task = match get_user_task_by_number(TidNumber::from(tgid.pid_number())) {
            Ok(task) => task,
            Err(_) => return Some(Err(StarryError::NotFound)),
        };
        let Some(fs_context) = task.as_thread().clone_scope_item(&FS_CONTEXT) else {
            return Some(Err(StarryError::NotFound));
        };
        Some(fs_context.lock().mount_namespace().clone())
    } else {
        None
    };

    let nsproxy = proc_data.namespace_snapshot();

    let nsfd: NsFd = match ns_type_str {
        "uts" => NsFd::Uts(nsproxy.uts_ns.clone()),
        "ipc" => NsFd::Ipc(nsproxy.ipc_ns.clone()),
        "mnt" => NsFd::Mnt {
            ns: nsproxy.mnt_ns.clone(),
            fs_ns: mnt_fs_ns.unwrap(),
        },
        "pid" => NsFd::Pid(proc_data.identity().active_namespace()),
        "pid_for_children" => NsFd::Pid(nsproxy.pid_ns_for_children.clone()),
        "time" => NsFd::Time(nsproxy.time_ns.clone()),
        "time_for_children" => NsFd::Time(nsproxy.time_ns_for_children.clone()),
        "net" => NsFd::Net(nsproxy.net_ns.clone()),
        "user" => NsFd::User(nsproxy.user_ns.clone()),
        "cgroup" => NsFd::Cgroup(nsproxy.cgroup_ns.clone()),
        _ => return Some(Err(StarryError::NotFound)),
    };

    drop(nsproxy);

    Some(Ok(nsfd))
}

ax_tracepoint::define_event_trace!(
    sys_enter_openat,
    TP_kops(crate::tracepoint::KernelTraceAux),
    TP_system(syscalls),
    TP_PROTO(dfd: i32, path: *const u8, o_flags: u32, mode: u32),
    TP_STRUCT__entry {
        dfd: i32,
        o_flags: u32,
        path: u64,
        mode: u32,
    },
    TP_fast_assign {
        dfd: dfd,
        path: path as u64,
        o_flags: o_flags,
        mode: mode,
    },
    TP_ident(__entry),
    TP_printk({
        format!(
            "dfd: {}, path: {:#x}, o_flags: {:?}, mode: {:?}",
            __entry.dfd, __entry.path, __entry.o_flags, __entry.mode
        )
    })
);

fn notify_open(result: &OpenResult, flags: u32, created: bool) {
    use crate::file::dnotify;
    if let OpenResult::File(file) = result {
        if created {
            dnotify::child(file.location(), dnotify::CREATE);
        } else if flags & (O_TRUNC | O_PATH) == O_TRUNC {
            dnotify::child(file.location(), dnotify::MODIFY);
        }
    }
    if flags & O_PATH == 0 {
        let loc = match result {
            OpenResult::File(f) => f.location(),
            OpenResult::Dir(d) => d,
        };
        crate::file::inotify::change(loc, linux_raw_sys::general::IN_OPEN);
    }
}

pub(super) fn open_export(
    current: &crate::task::UserTaskRef,
    loc: Location,
    flags: u32,
) -> StarryResult<isize> {
    if flags & (O_CREAT | O_EXCL) != 0
        || flags & O_TMPFILE == O_TMPFILE
        || flags & O_ACCMODE == O_ACCMODE
    {
        return Err(StarryError::InvalidInput);
    }
    if loc.node_type() == NodeType::Symlink && flags & O_PATH == 0 {
        return Err(StarryError::FilesystemLoop);
    }
    let cred = current.as_thread().cred();
    let options = flags_to_options(flags as i32, 0, (cred.fsuid, cred.fsgid));
    let result = options.open_loc_with_credentials(loc, &mutation_credentials(&cred))?;
    notify_open(&result, flags, false);
    let ns = mount_table_namespace(current, &result);
    add_to_fd(current, result, flags, ns).map(|fd| fd as isize)
}

/// Open or create a file.
/// fd: file descriptor
/// filename: file path to be opened or created
/// flags: open flags
/// mode: see man 7 inode
/// return new file descriptor if succeed, or return -1.
pub fn sys_openat(
    current: &crate::task::UserTaskRef,
    dirfd: c_int,
    path: *const c_char,
    flags: i32,
    mode: __kernel_mode_t,
) -> StarryResult<isize> {
    // call tp:trace_sys_enter_openat
    trace_sys_enter_openat(dirfd, path as _, flags as _, mode);

    let curr = current;
    let thread = curr.as_thread();
    let path = vm_load_path_string(current, path)?;
    debug!("sys_openat <= {dirfd} {path:?} {flags:#o} {mode:#o}");

    let uflags = flags as u32;

    // Empty pathname → ENOENT. openat() does not accept AT_EMPTY_PATH.
    // Fixes bug-openat-empty-path-no-enoent.
    if path.is_empty() {
        return Err(StarryError::NotFound);
    }

    // O_CREAT|O_DIRECTORY is an invalid combination: open() cannot create
    // a directory. man: "EINVAL — flags contains an invalid value."
    // Fixes bug-open-creat-directory-einval.
    // Exception: O_PATH ignores O_CREAT, so still allow PATH|CREAT|DIRECTORY.
    if uflags & O_CREAT != 0 && uflags & O_DIRECTORY != 0 && uflags & O_PATH == 0 {
        return Err(StarryError::InvalidInput);
    }

    // O_TMPFILE requires O_RDWR or O_WRONLY. man: "EINVAL — O_TMPFILE was
    // specified in flags, but neither O_WRONLY nor O_RDWR was specified."
    // Fixes bug-open-tmpfile-no-einval.
    //
    // Exception: O_PATH ignores all flags except O_CLOEXEC/O_DIRECTORY/O_NOFOLLOW
    // (see flags_to_options PATH override below). On Linux, O_PATH|O_TMPFILE|RDONLY
    // is accepted as an O_PATH handle (TMPFILE/access bits ignored), not EINVAL.
    if uflags & O_TMPFILE == O_TMPFILE && uflags & 0b11 == O_RDONLY && uflags & O_PATH == 0 {
        return Err(StarryError::InvalidInput);
    }

    if let Some(result) = try_reopen_self_pipe(&path, uflags) {
        return result;
    }
    if let Some(result) = try_reopen_self_file(current, &path, uflags) {
        return result;
    }

    // Absolute path: man "If pathname is absolute, then dirfd is ignored."
    // starry with_fs() unconditionally calls Directory::from_fd(dirfd),
    // so invalid dirfd would EBADF before the abs-path shortcut applies.
    // Same pattern as resolve_at (PR #605) / sys_fchownat (PR #588).
    // Fixes bug-openat-abs-path-honors-invalid-dirfd.
    let dirfd = if path.starts_with('/') {
        AT_FDCWD as _
    } else {
        dirfd
    };

    // Intercept /proc/<pid>/ns/<type> opens: create an NsFd instead of
    // a regular file descriptor so that setns(2) receives a valid target.
    if uflags & O_NOFOLLOW == 0
        && let Some(result) = lookup_nsfd(current, &path)
    {
        let nsfd = result?;
        if uflags & O_DIRECTORY != 0 {
            return Err(StarryError::NotADirectory);
        }
        if uflags & O_ACCMODE != O_RDONLY {
            return Err(StarryError::PermissionDenied);
        }
        return nsfd
            .add_to_fd_table(uflags & O_CLOEXEC != 0)
            .map(|fd| fd as isize);
    }

    let cred = thread.cred();
    let mutation_cred = mutation_credentials(&cred);
    let mut options = flags_to_options(flags, mode, (cred.fsuid, cred.fsgid));
    options.umask(thread.proc_data.umask());
    if uflags & O_TMPFILE == O_TMPFILE && uflags & O_PATH == 0 {
        let result = with_fs(dirfd, |fs| {
            let (dir, _) = fs.resolve_with_search_checked(&path, |d| {
                fs.check_search_path(d, fs.permission_boundary(), &mutation_cred)
            })?;
            Ok(options.open_tmpfile(&dir, &mutation_cred)?)
        })?;
        return add_to_fd(current, result, uflags, None).map(|fd| fd as isize);
    }
    let should_notify_create = uflags & O_CREAT != 0
        && uflags & O_PATH == 0
        && with_fs(dirfd, |fs| match fs.resolve_no_follow(&path) {
            Ok(_) => Ok(false),
            Err(VfsError::NotFound) => Ok(true),
            Err(err) => Err(err.into()),
        })?;

    // Open first, then install the file so filesystem errors propagate unchanged.
    let result = with_fs(dirfd, |fs| {
        Ok(options.open_with_credentials(fs, path, &mutation_cred)?)
    })?;
    notify_open(&result, uflags, should_notify_create);
    let mount_table_namespace = mount_table_namespace(current, &result);
    let fd = add_to_fd(current, result, flags as _, mount_table_namespace)?;
    Ok(fd as isize)
}

pub fn sys_openat2(
    current: &crate::task::UserTaskRef,
    dirfd: c_int,
    path: *const c_char,
    how: *const OpenHow,
    size: usize,
) -> StarryResult<isize> {
    let base_size = size_of::<OpenHow>();
    if size < base_size {
        return Err(StarryError::InvalidInput);
    }
    if size > PAGE_SIZE_4K {
        return Err(StarryError::ArgumentListTooLong);
    }

    let how_value = how.vm_read(current)?;
    openat2_check_extra_bytes(current, how, size)?;

    if how_value.flags & !OPENAT2_VALID_FLAGS != 0 {
        return Err(StarryError::InvalidInput);
    }
    // Unlike openat, openat2 rejects flags incompatible with O_PATH instead
    // of silently discarding them, including when resolve is zero.
    if how_value.flags & O_PATH as u64 != 0
        && how_value.flags & !((O_PATH | O_CLOEXEC | O_DIRECTORY | O_NOFOLLOW) as u64) != 0
    {
        return Err(StarryError::InvalidInput);
    }
    if how_value.mode & !0o7777 != 0 {
        return Err(StarryError::InvalidInput);
    }
    if how_value.mode != 0 && how_value.flags & ((O_CREAT | O_TMPFILE) as u64) == 0 {
        return Err(StarryError::InvalidInput);
    }
    if how_value.resolve & !OPENAT2_VALID_RESOLVE != 0 {
        return Err(StarryError::InvalidInput);
    }
    let resolve = how_value.resolve as u32;
    if resolve & RESOLVE_BENEATH != 0 && resolve & RESOLVE_IN_ROOT != 0 {
        return Err(StarryError::InvalidInput);
    }
    // The VFS cannot yet promise a nonblocking, cache-only path walk.
    if resolve & RESOLVE_CACHED != 0 {
        return Err(StarryError::WouldBlock);
    }

    let flags: i32 = how_value
        .flags
        .try_into()
        .map_err(|_| StarryError::InvalidInput)?;
    let mode: __kernel_mode_t = how_value
        .mode
        .try_into()
        .map_err(|_| StarryError::InvalidInput)?;
    let uflags = flags as u32;

    if uflags & O_CREAT != 0 && uflags & O_DIRECTORY != 0 && uflags & O_PATH == 0 {
        return Err(StarryError::InvalidInput);
    }
    if uflags & O_TMPFILE == O_TMPFILE && uflags & 0b11 == O_RDONLY && uflags & O_PATH == 0 {
        return Err(StarryError::InvalidInput);
    }

    if how_value.resolve == 0 {
        return sys_openat(current, dirfd, path, flags, mode);
    }

    let path = vm_load_path_string(current, path)?;
    if path.is_empty() {
        return Err(StarryError::NotFound);
    }
    let beneath = resolve & RESOLVE_BENEATH != 0;
    let in_root = resolve & RESOLVE_IN_ROOT != 0;
    let no_xdev = resolve & RESOLVE_NO_XDEV != 0;
    if path.starts_with('/') && beneath {
        return Err(StarryError::CrossesDevices);
    }
    let dirfd = if path.starts_with('/') && !in_root {
        AT_FDCWD
    } else {
        dirfd
    };
    let thread = current.as_thread();
    let cred = thread.cred();
    let mutation_cred = mutation_credentials(&cred);
    let mut options = flags_to_options(flags, mode, (cred.fsuid, cred.fsgid));
    options.umask(thread.proc_data.umask());
    let mut should_notify_create = false;
    let result = with_fs(dirfd, |fs| {
        use alloc::{collections::VecDeque, string::String};

        use ax_fs_ng::vfs::FsContext;
        use axfs_ng_vfs::NodePermission;
        let anchor = fs.current_dir();
        let root = if in_root { anchor } else { fs.root_dir() };
        let mut dir = if path.starts_with('/') {
            root.clone()
        } else {
            anchor.clone()
        };
        let mut parts: VecDeque<String> = path
            .split('/')
            .filter(|n| !n.is_empty())
            .map(String::from)
            .collect();
        let mut must_be_dir = path.ends_with('/');
        let mut links = 0;
        let mut ancestors = Vec::new();
        while let Some(name) = parts.pop_front() {
            dir.check_is_dir()?;
            FsContext::check_permission(&dir, &mutation_cred, NodePermission::OTHER_EXEC)?;
            if name == "." {
                continue;
            }
            if name == ".." {
                if let Some(parent) = ancestors.pop() {
                    dir = parent;
                } else if beneath {
                    return Err(StarryError::CrossesDevices);
                } else if !dir.ptr_eq(root) && !in_root {
                    dir = dir.parent().unwrap_or(dir);
                }
                if no_xdev && !Arc::ptr_eq(dir.mountpoint(), anchor.mountpoint()) {
                    return Err(StarryError::CrossesDevices);
                }
                continue;
            }
            let last = parts.is_empty();
            let child = match dir.lookup_no_follow(&name) {
                Ok(loc) => loc,
                Err(VfsError::NotFound) if last && !must_be_dir && uflags & O_CREAT != 0 => {
                    // Only the already-checked parent and final basename
                    // are passed to creation. Never follow a racing symlink.
                    options.no_follow(true);
                    let parent = fs.with_current_dir(dir)?;
                    should_notify_create = true;
                    return Ok(options.open_with_credentials(&parent, &name, &mutation_cred)?);
                }
                Err(err) => return Err(err.into()),
            };
            if no_xdev && !Arc::ptr_eq(dir.mountpoint(), child.mountpoint()) {
                return Err(StarryError::CrossesDevices);
            }
            if last && uflags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL {
                return Err(StarryError::AlreadyExists);
            }
            if child.node_type() == NodeType::Symlink {
                if last && !must_be_dir && uflags & O_NOFOLLOW != 0 {
                    if uflags & O_PATH == 0 {
                        return Err(StarryError::FilesystemLoop);
                    }
                    dir = child;
                    break;
                }
                links += 1;
                let magic = child.filesystem().name() == "proc"
                    && (matches!(dir.name().as_ref(), "fd" | "ns")
                        || matches!(name.as_str(), "exe" | "root" | "cwd"));
                if child.mountpoint().mount_flags() & 256 != 0
                    || links > 40
                    || resolve & RESOLVE_NO_SYMLINKS != 0
                    || (magic && (beneath || in_root || resolve & RESOLVE_NO_MAGICLINKS != 0))
                {
                    return Err(StarryError::FilesystemLoop);
                }
                let target = child.read_link()?;
                if target.is_empty() {
                    return Err(StarryError::NotFound);
                }
                if target.starts_with('/') {
                    if beneath || (no_xdev && !Arc::ptr_eq(dir.mountpoint(), root.mountpoint())) {
                        return Err(StarryError::CrossesDevices);
                    }
                    ancestors.clear();
                    dir = root.clone();
                }
                if last && target.ends_with('/') {
                    must_be_dir = true;
                }
                for part in target.rsplit('/').filter(|p| !p.is_empty()) {
                    parts.push_front(part.into());
                }
                continue;
            }
            ancestors.push(dir);
            dir = child;
        }
        if must_be_dir {
            dir.check_is_dir()?;
        }
        if uflags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL {
            return Err(StarryError::AlreadyExists);
        }
        if uflags & O_TMPFILE == O_TMPFILE {
            return Ok(options.open_tmpfile(&dir, &mutation_cred)?);
        }
        Ok(options.open_loc_with_credentials(dir, &mutation_cred)?)
    })?;
    notify_open(&result, uflags, should_notify_create);
    let mount_table_namespace = mount_table_namespace(current, &result);
    add_to_fd(current, result, flags as u32, mount_table_namespace).map(|fd| fd as isize)
}

/// Open a file by `filename` and insert it into the file descriptor table.
///
/// Return its index in the file table (`fd`). Return `EMFILE` if it already
/// has the maximum number of files open.
#[cfg(target_arch = "x86_64")]
pub fn sys_open(
    current: &crate::task::UserTaskRef,
    path: *const c_char,
    flags: i32,
    mode: __kernel_mode_t,
) -> crate::StarryResult<isize> {
    sys_openat(current, AT_FDCWD as _, path, flags, mode)
}

#[cfg(target_arch = "x86_64")]
pub fn sys_creat(
    current: &crate::task::UserTaskRef,
    path: *const c_char,
    mode: __kernel_mode_t,
) -> crate::StarryResult<isize> {
    sys_openat(
        current,
        AT_FDCWD as _,
        path,
        (O_CREAT | O_WRONLY | O_TRUNC) as _,
        mode,
    )
}

pub fn sys_close(fd: c_int) -> StarryResult<isize> {
    debug!("sys_close <= {fd}");
    close_file_like(fd)?;
    Ok(0)
}

bitflags! {
    #[derive(Debug, Clone, Copy)]
    struct CloseRangeFlags: u32 {
        const UNSHARE = 1 << 1;
        const CLOEXEC = 1 << 2;
    }
}

pub fn sys_close_range(
    current: &crate::task::UserTaskRef,
    first: u32,
    last: u32,
    flags: u32,
) -> crate::StarryResult<isize> {
    if last < first {
        return Err(StarryError::InvalidInput);
    }
    let flags = CloseRangeFlags::from_bits(flags).ok_or(StarryError::InvalidInput)?;
    debug!("sys_close_range <= fds: [{first}, {last}], flags: {flags:?}");
    if flags.contains(CloseRangeFlags::UNSHARE) {
        let curr = current;
        let new_files = Arc::new(RawSpinRwLock::new(
            crate::file::current_fd_table().read().clone(),
        ));
        let retired = curr.as_thread().with_current_scope_mut(|scope| {
            core::mem::replace(
                FD_TABLE.scope_mut(scope).deref_mut(),
                crate::file::new_file_table_scope(new_files),
            )
        });
        // Releasing the last reference to the old table can close files.
        drop(retired);
    }

    let cloexec = flags.contains(CloseRangeFlags::CLOEXEC);
    let current_fd_table = crate::file::current_fd_table();
    let mut fd_table = current_fd_table.write();
    // Collect closed fds and defer `release_locks_on_close` until after the
    // table write lock is dropped. `release_locks_on_close()` walks every fd
    // table through `fd_tables_contain_file()` (which acquires `FD_TABLE`),
    // so running it under the write guard self-deadlocks on the first closed
    // fd — every `dup2()`/`dup3()` that replaces an open fd (shell pipeline
    // setup) hangs. Mirrors the `close_all_fds` / execve CLOEXEC pattern.
    let mut closing = alloc::vec::Vec::new();
    if let Some(max_index) = fd_table.last_id() {
        for fd in first..=last.min(max_index as u32) {
            if cloexec {
                let _ = fd_table.set_cloexec(fd as _, true);
            } else if let Some(f) = fd_table.remove(fd as _) {
                closing.push(f);
            }
        }
    }
    drop(fd_table);
    for f in closing {
        crate::file::release_locks_on_close(f);
    }

    Ok(0)
}

fn dup_fd(old_fd: c_int, cloexec: bool) -> StarryResult<isize> {
    let f = get_file_like(old_fd)?;
    let new_fd = add_file_like(f, cloexec)?;
    Ok(new_fd as _)
}

fn dup_fd_min(
    current: &crate::task::UserTaskRef,
    old_fd: c_int,
    min_fd: c_int,
    cloexec: bool,
) -> crate::StarryResult<isize> {
    if min_fd < 0 {
        return Err(StarryError::InvalidInput);
    }
    let f = get_file_like(old_fd)?;
    let max_nofile = current.as_thread().proc_data.rlimit_current(RLIMIT_NOFILE) as i32;
    let current_fd_table = crate::file::current_fd_table();
    let mut fd_table = current_fd_table.write();
    for candidate in min_fd..max_nofile {
        let entry = FileDescriptor {
            inner: f.clone(),
            cloexec,
        };
        if fd_table.add_at(candidate as _, entry).is_ok() {
            return Ok(candidate as isize);
        }
    }
    Err(StarryError::TooManyOpenFiles)
}

pub fn sys_dup(old_fd: c_int) -> StarryResult<isize> {
    debug!("sys_dup <= {old_fd}");
    dup_fd(old_fd, false)
}

#[cfg(target_arch = "x86_64")]
pub fn sys_dup2(old_fd: c_int, new_fd: c_int) -> StarryResult<isize> {
    if old_fd == new_fd {
        get_file_like(new_fd)?;
        return Ok(new_fd as _);
    }
    sys_dup3(old_fd, new_fd, 0)
}

bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Dup3Flags: c_int {
        const O_CLOEXEC = O_CLOEXEC as _; // Close on exec
    }
}

pub fn sys_dup3(old_fd: c_int, new_fd: c_int, flags: c_int) -> StarryResult<isize> {
    let flags = Dup3Flags::from_bits(flags).ok_or(StarryError::InvalidInput)?;
    debug!("sys_dup3 <= old_fd: {old_fd}, new_fd: {new_fd}, flags: {flags:?}");

    if old_fd == new_fd {
        return Err(StarryError::InvalidInput);
    }

    let current_fd_table = crate::file::current_fd_table();
    let mut fd_table = current_fd_table.write();
    let mut f = fd_table
        .get(old_fd as _)
        .cloned()
        .ok_or(StarryError::BadFileDescriptor)?;
    f.cloexec = flags.contains(Dup3Flags::O_CLOEXEC);

    // Linux returns EBUSY when dup2/dup3 races an fd allocation that has
    // reserved this number but has not installed its file yet.
    if fd_table.is_reserved(new_fd as _) {
        return Err(StarryError::ResourceBusy);
    }

    let prev = fd_table.remove(new_fd as _);
    fd_table
        .add_at(new_fd as _, f)
        .map_err(|_| StarryError::BadFileDescriptor)?;
    drop(fd_table);
    // `release_locks_on_close()` walks all fd tables via
    // `fd_tables_contain_file()` (acquiring `FD_TABLE`), so it must run AFTER
    // the write lock is released — otherwise every dup2()/dup3() that replaces
    // an open fd self-deadlocks (shell pipeline redirection, etc.).
    if let Some(prev) = prev {
        crate::file::release_locks_on_close(prev);
    }

    Ok(new_fd as _)
}

pub fn sys_fcntl(
    current: &crate::task::UserTaskRef,
    fd: c_int,
    cmd: c_int,
    arg: usize,
) -> crate::StarryResult<isize> {
    debug!("sys_fcntl <= fd: {fd} cmd: {cmd} arg: {arg}");

    if let Some(r) = super::lock::dispatch_fcntl(current, fd, cmd, arg) {
        return r;
    }

    match cmd as u32 {
        F_DUPFD => dup_fd_min(current, fd, arg as _, false),
        F_DUPFD_CLOEXEC => dup_fd_min(current, fd, arg as _, true),
        F_SETFL => {
            let f = get_file_like(fd)?;
            // linux-raw-sys exposes the O_ASYNC file status bit as FASYNC.
            let async_mode = arg & (FASYNC as usize) != 0;
            let async_mode_changed = async_mode != f.async_mode();
            if async_mode_changed && !f.supports_async_mode() {
                return Err(StarryError::NotATty);
            }
            f.set_nonblocking(arg & (O_NONBLOCK as usize) > 0)?;
            f.set_append(arg & (O_APPEND as usize) > 0)?;
            if let Some(pipe) = f.downcast_ref::<Pipe>() {
                pipe.set_packet_mode(arg & O_DIRECT as usize != 0);
            }
            if async_mode_changed {
                if let Some(pipe) = f.downcast_ref::<Pipe>() {
                    pipe.configure_async(async_mode.then_some(fd));
                } else {
                    f.set_async_mode(async_mode)?;
                }
            }
            Ok(0)
        }
        F_GETFL => {
            let f = get_file_like(fd)?;

            let mut ret = f.open_flags() & !O_APPEND;
            if f.nonblocking() {
                ret |= O_NONBLOCK;
            }
            if f.append() {
                ret |= O_APPEND;
            }
            if f.async_mode() {
                // linux-raw-sys exposes the O_ASYNC file status bit as FASYNC.
                ret |= FASYNC;
            }

            Ok(ret as _)
        }
        F_GETFD => {
            let cloexec = crate::file::current_fd_table()
                .read()
                .get(fd as _)
                .ok_or(StarryError::BadFileDescriptor)?
                .cloexec;
            Ok(if cloexec { FD_CLOEXEC as _ } else { 0 })
        }
        F_SETFD => {
            let cloexec = arg & FD_CLOEXEC as usize != 0;
            crate::file::current_fd_table()
                .write()
                .set_cloexec(fd as _, cloexec)?;
            Ok(0)
        }
        F_SETOWN => {
            let f = get_file_like(fd)?;
            f.set_owner(arg as i32)?;
            Ok(0)
        }
        F_GETOWN => {
            let f = get_file_like(fd)?;
            Ok(f.owner()? as _)
        }
        F_SETLEASE | F_GETLEASE => {
            use ax_fs_ng::file::LeaseKind;
            use starry_signal::{SignalInfo, Signo};
            let file = File::from_fd(fd)?;
            let inner = file.inner();
            if inner.is_path() {
                return Err(StarryError::BadFileDescriptor);
            }
            if cmd as u32 == F_GETLEASE {
                return Ok(match inner.lease() {
                    Some(LeaseKind::Read) => F_RDLCK,
                    Some(LeaseKind::Write) => F_WRLCK,
                    None => F_UNLCK,
                } as isize);
            }
            let loc = inner.location();
            if loc.node_type() != NodeType::RegularFile {
                return Err(StarryError::InvalidInput);
            }
            let cred = current.as_thread().cred();
            if loc.metadata()?.uid != cred.fsuid && !cred.has_cap(CAP_LEASE) {
                return Err(StarryError::PermissionDenied);
            }
            let kind = match arg as u32 {
                F_RDLCK => LeaseKind::Read,
                F_WRLCK => LeaseKind::Write,
                F_UNLCK => {
                    inner.set_lease(None)?;
                    return Ok(0);
                }
                _ => return Err(StarryError::InvalidInput),
            };
            let owner = Arc::downgrade(&current.as_thread().proc_data);
            inner.set_lease(Some((
                kind,
                Arc::new(move || {
                    if let Some(process) = owner.upgrade() {
                        let _ = crate::task::send_signal_to_process_data(
                            &process,
                            Some(SignalInfo::new_kernel(Signo::SIGIO)),
                        );
                    }
                }),
            )))?;
            Ok(0)
        }
        F_GETPIPE_SZ => {
            let pipe = Pipe::from_fd(fd)?;
            Ok(pipe.capacity() as _)
        }
        F_SETPIPE_SZ => {
            let pipe = Pipe::from_fd(fd)?;
            if current.as_thread().cred().has_cap_sys_resource() {
                set_pipe_size(&pipe, arg)
            } else {
                pipe.resize_with_limit(
                    arg,
                    Pipe::max_size(),
                    current.as_thread().cred().has_cap_sys_admin(),
                )?;
                Ok(pipe.capacity() as _)
            }
        }
        F_GET_SEALS => {
            let memfd = Memfd::from_fd(fd)?;
            Ok(memfd.get_seals() as _)
        }
        F_ADD_SEALS => {
            let memfd = Memfd::from_fd(fd)?;
            if get_file_like(fd)?.validate_write_access().is_err() {
                return Err(StarryError::OperationNotPermitted);
            }
            memfd.add_seals(arg as u32)?;
            Ok(0)
        }
        // F_GET_RW_HINT (1035), F_SET_RW_HINT (1036), F_GET_FILE_RW_HINT (1037),
        // F_SET_FILE_RW_HINT (1038) — Linux 4.13+ I/O priority hints. They are
        // advisory and we keep no per-file/inode hint state, but the ABI is not a
        // bare no-op: the `arg` is a user `u64 *`. GET must write the current hint
        // back (so callers read a defined value, and a bad/NULL pointer faults);
        // SET must read the requested hint and reject unknown values with EINVAL.
        // RocksDB/BookKeeper/Pulsar use these for WAL/SST files.
        1035 | 1037 => {
            // No stored hint → report the implicit default RWH_WRITE_LIFE_NOT_SET.
            (arg as *mut u64).vm_write(current, 0u64)?;
            Ok(0)
        }
        1036 | 1038 => {
            let hint = (arg as *const u64).vm_read(current)?;
            // Valid hints are RWH_WRITE_LIFE_NOT_SET..=RWH_WRITE_LIFE_EXTREME (0..=5).
            if hint > 5 {
                return Err(StarryError::InvalidInput);
            }
            Ok(0)
        }
        1026 => crate::file::dnotify::register(fd, arg as u32), // F_NOTIFY
        10 | 11 | 15 | 16 => {
            let f = get_file_like(fd)?;
            if matches!(cmd, 10 | 11)
                && let Some(dir) = f.downcast_ref::<Directory>()
            {
                return dir.notify_signal((cmd == 10).then_some(arg));
            }
            // Other descriptor kinds retain their advisory fallback.
            let Some(pipe) = f.downcast_ref::<Pipe>() else {
                return Ok(0);
            };
            match cmd {
                10 => pipe.set_async_signal(arg)?,
                11 => return Ok(pipe.async_signal()),
                15 => {
                    let [kind, pid] = (arg as *const [i32; 2]).vm_read(current)?;
                    pipe.set_async_owner(kind, pid)?;
                }
                16 => (arg as *mut [i32; 2]).vm_write(current, pipe.async_owner())?,
                _ => unreachable!(),
            }
            Ok(0)
        }
        _ => {
            warn!("unsupported fcntl parameters: cmd: {cmd}");
            Err(StarryError::InvalidInput)
        }
    }
}

fn set_pipe_size(pipe: &Pipe, size: usize) -> StarryResult<isize> {
    pipe.resize(size)?;
    Ok(pipe.capacity() as _)
}

pub fn sys_flock(
    current: &crate::task::UserTaskRef,
    fd: c_int,
    operation: c_int,
) -> crate::StarryResult<isize> {
    debug!("flock <= fd: {fd}, operation: {operation}");
    super::lock::flock_op(current, fd, operation)
}

#[cfg(all(test, axtest))]
fn fcntl_setpipe_size_returns_capacity_for_test() -> bool {
    let (read_end, _write_end) = Pipe::new();
    matches!(set_pipe_size(&read_end, 4097), Ok(8192))
}

#[cfg(all(test, axtest))]
fn pipe_size_rounding_and_rejection_rules_hold_for_test() -> bool {
    // Sub-page sizes round up to one page (4096).
    let (read_end, _write_end) = Pipe::new();
    matches!(set_pipe_size(&read_end, 1), Ok(4096))
        // Power-of-two page multiples stay unchanged.
        && matches!(set_pipe_size(&read_end, 8192), Ok(8192))
        // Non-power-of-two sizes round up to the next power of two.
        && matches!(set_pipe_size(&read_end, 4097), Ok(8192))
        // Sizes at exactly RING_BUFFER_MAX_SIZE (1 MiB) succeed.
        && matches!(
            set_pipe_size(&read_end, 1024 * 1024),
            Ok(capacity) if capacity == 1024 * 1024
        )
        // Sizes above RING_BUFFER_MAX_SIZE are rejected.
        && set_pipe_size(&read_end, 1024 * 1024 + 1).is_err()
        // Zero rounds up to a single page.
        && matches!(set_pipe_size(&read_end, 0), Ok(4096))
}

#[cfg(all(test, axtest))]
mod tests {
    #[cfg(axtest)]
    #[axtest::axtest]
    fn fcntl_setpipe_size_returns_capacity() {
        assert!(super::fcntl_setpipe_size_returns_capacity_for_test());
    }

    #[cfg(axtest)]
    #[axtest::axtest]
    fn pipe_size_rounding_and_rejection_rules_hold() {
        assert!(super::pipe_size_rounding_and_rejection_rules_hold_for_test());
    }
}
