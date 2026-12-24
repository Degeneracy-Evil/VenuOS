use core::ffi::{c_char, c_int};

use ax_fs_ng::vfs::FsContext;
use axfs_ng_vfs::NodePermission;
use linux_raw_sys::general::{
    AT_FDCWD, AT_SYMLINK_NOFOLLOW, IN_CLOEXEC, IN_DONT_FOLLOW, IN_NONBLOCK,
};

use crate::{
    StarryError, StarryResult,
    file::{FileLike, add_file_like, get_file_like, inotify::Inotify, resolve_at_checked},
    mm::vm_load_path_string,
};

pub fn sys_inotify_init1(flags: u32) -> StarryResult<isize> {
    debug!("sys_inotify_init1 <= flags: {flags}");

    let valid_flags = IN_CLOEXEC | IN_NONBLOCK;
    if flags & !valid_flags != 0 {
        return Err(StarryError::InvalidInput);
    }

    let inotify = Inotify::new()?;
    inotify.set_nonblocking(flags & IN_NONBLOCK != 0)?;
    add_file_like(inotify as _, flags & IN_CLOEXEC != 0).map(|fd| fd as _)
}

pub fn sys_inotify_add_watch(
    current: &crate::task::UserTaskRef,
    fd: c_int,
    path: *const c_char,
    mask: u32,
) -> crate::StarryResult<isize> {
    let path = vm_load_path_string(current, path)?;
    debug!("sys_inotify_add_watch <= fd: {fd}, path: {path}, mask: {mask}");

    let cred = current.as_thread().cred();
    let credentials = super::mutation_credentials(&cred);
    let flags = if mask & IN_DONT_FOLLOW != 0 {
        AT_SYMLINK_NOFOLLOW
    } else {
        0
    };
    let loc = resolve_at_checked(AT_FDCWD, Some(&path), flags, |dir| {
        FsContext::check_permission(dir, &credentials, NodePermission::OTHER_EXEC)
    })?
    .into_file()
    .ok_or(StarryError::InvalidInput)?;
    FsContext::check_permission(&loc, &credentials, NodePermission::OTHER_READ)?;
    let inotify = get_file_like(fd)?
        .downcast_arc::<Inotify>()
        .map_err(|_| StarryError::InvalidInput)?;
    inotify.add_watch(&loc, mask).map(|wd| wd as isize)
}

pub fn sys_inotify_rm_watch(fd: c_int, wd: c_int) -> StarryResult<isize> {
    debug!("sys_inotify_rm_watch <= fd: {fd}, wd: {wd}");

    let inotify = get_file_like(fd)?
        .downcast_arc::<Inotify>()
        .map_err(|_| StarryError::InvalidInput)?;
    inotify.rm_watch(wd).map(|()| 0)
}
