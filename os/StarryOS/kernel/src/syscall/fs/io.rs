use alloc::{borrow::Cow, sync::Arc, vec, vec::Vec};
use core::ffi::{c_char, c_int};

use ax_fs_ng::vfs::{FileFlags, OpenOptions};
use ax_io::{IoBuf, Read, Seek, SeekFrom};
use axfs_ng_vfs::{
    DirectoryCursor, FileRangeOperation, NodePermission, NodeType, PreallocationMode,
};
use axpoll::{IoEvents, Pollable};
use linux_raw_sys::general::{
    __kernel_off_t, FALLOC_FL_COLLAPSE_RANGE, FALLOC_FL_INSERT_RANGE, FALLOC_FL_KEEP_SIZE,
    FALLOC_FL_PUNCH_HOLE, FALLOC_FL_ZERO_RANGE, O_APPEND,
};
use syscalls::Sysno;

use super::memfd::{
    memfd_check_resize_seals, memfd_check_write_seal, memfd_checks_before_stream_write,
    memfd_checks_before_write_at,
};
use crate::{
    Errno, StarryError, StarryResult,
    file::{Directory, File, FileLike, MountTableFile, Pipe, dnotify, get_file_like, memfd::Memfd},
    ipc::mqueue::MqDescriptor,
    mm::{
        IoVec, IoVectorBuf, UserConstPtr, VmBytes, VmBytesMut, VmMutPtr, VmPtr, check_access,
        prepare_user_read, vm_load_path_string,
    },
    task::UserTaskRef,
};

/// Get a [`File`] from fd, converting type-mismatch errors to ESPIPE.
/// Use this for syscalls that require a regular file fd and should return
/// ESPIPE for pipes/sockets (lseek, pread, pwrite, fallocate, etc.).
fn file_or_espipe(fd: c_int) -> StarryResult<Arc<File>> {
    File::from_fd(fd).map_err(|e| {
        if matches!(
            e,
            StarryError::IsADirectory | StarryError::BadFileDescriptor
        ) {
            e
        } else {
            StarryError::from(Errno::ESPIPE)
        }
    })
}

/// Like `file_or_espipe`, but for write operations: converts IsADirectory
/// to BadFileDescriptor because directories cannot be opened for writing.
/// and verifies that the file descriptor is writable.
fn file_or_espipe_write(fd: c_int) -> StarryResult<Arc<File>> {
    let f = file_or_espipe(fd).map_err(|e| {
        if matches!(e, StarryError::IsADirectory) {
            StarryError::BadFileDescriptor
        } else {
            e
        }
    })?;
    let _ = f.inner().access(FileFlags::WRITE)?;
    Ok(f)
}

/// Resolve the regular-file backend for a positioned write.
///
/// Linux rejects nonseekable objects with `ESPIPE`, but a seekable file that
/// is not open for writing must report `EBADF` before user-buffer import.
fn positioned_write_file(file_like: &Arc<dyn FileLike>) -> StarryResult<&File> {
    let file = if let Some(file) = file_like.downcast_ref::<File>() {
        file
    } else if let Some(memfd) = file_like.downcast_ref::<Memfd>() {
        memfd.inner().as_ref()
    } else if let Some(mount_table) = file_like.downcast_ref::<MountTableFile>() {
        mount_table.inner().as_ref()
    } else if file_like.is::<Directory>() {
        return Err(StarryError::BadFileDescriptor);
    } else {
        return Err(StarryError::from(Errno::ESPIPE));
    };
    file.validate_write_access()?;
    Ok(file)
}

fn offset_from_hilo(pos_l: __kernel_off_t, _pos_h: usize) -> __kernel_off_t {
    #[cfg(target_pointer_width = "32")]
    {
        let offset = ((_pos_h as u64) << 32) | (pos_l as u32 as u64);
        offset as i64 as __kernel_off_t
    }

    #[cfg(target_pointer_width = "64")]
    {
        pos_l
    }
}

struct DummyFd;
impl FileLike for DummyFd {
    fn validate_write_access(&self) -> StarryResult {
        Err(StarryError::InvalidInput)
    }

    fn path(&self) -> Cow<'_, str> {
        "anon_inode:[dummy]".into()
    }
}
impl Pollable for DummyFd {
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

pub fn sys_dummy_fd(current: &UserTaskRef, sysno: Sysno) -> StarryResult<isize> {
    if current.name().starts_with("qemu-") {
        // We need to be honest to qemu, since it can automatically fallback to
        // other strategies.
        return Err(StarryError::Unsupported);
    }
    warn!("Dummy fd created: {sysno}");
    DummyFd.add_to_fd_table(false).map(|fd| fd as isize)
}

/// Read data from the file indicated by `fd`.
///
/// Return the read size if success.
pub fn sys_read(current: &UserTaskRef, fd: i32, buf: *mut u8, len: usize) -> StarryResult<isize> {
    debug!("sys_read <= fd: {fd}, buf: {buf:p}, len: {len}");
    Ok(get_file_like(fd)?.read(&mut VmBytesMut::new(current, buf, len))? as _)
}

pub fn sys_readv(
    current: &UserTaskRef,
    fd: i32,
    iov: *const IoVec,
    iovcnt: usize,
) -> StarryResult<isize> {
    debug!("sys_readv <= fd: {fd}, iovcnt: {iovcnt}");
    let f = get_file_like(fd)?;
    f.read(&mut IoVectorBuf::new(current, iov, iovcnt)?.into_io())
        .map(|n| n as _)
}

fn file_size_limit(current: &UserTaskRef) -> u64 {
    current
        .as_thread()
        .proc_data
        .rlimit(linux_raw_sys::general::RLIMIT_FSIZE)
        .current
}

fn file_too_large(current: &UserTaskRef) -> StarryError {
    use starry_signal::{SignalInfo, Signo};
    let _ = crate::task::send_signal_to_task(
        current,
        None,
        Some(SignalInfo::new_kernel(Signo::SIGXFSZ)),
    );
    StarryError::from(Errno::EFBIG)
}

fn check_growth(current: &UserTaskRef, file: &File, size: u64) -> StarryResult<()> {
    if size > file_size_limit(current) && size > file.inner().location().len()? {
        return Err(file_too_large(current));
    }
    Ok(())
}

/// A write reaching the limit can commit its prefix. Signal only if no
/// bytes fit. Non-regular descriptors do not consume RLIMIT_FSIZE.
fn write_len(
    current: &UserTaskRef,
    target: &Arc<dyn FileLike>,
    offset: Option<u64>,
    len: usize,
) -> StarryResult<usize> {
    let limit = file_size_limit(current);
    if len == 0 || limit == u64::MAX {
        return Ok(len);
    }
    let file = if let Some(f) = target.downcast_ref::<File>() {
        f
    } else if let Some(m) = target.downcast_ref::<Memfd>() {
        m.inner().as_ref()
    } else {
        return Ok(len);
    };
    if file.inner().location().node_type() != NodeType::RegularFile {
        return Ok(len);
    }
    let start = match offset {
        Some(pos) => pos,
        None if file.append() => file.inner().location().len()?,
        None => file.inner().position().unwrap_or(0),
    };
    if start >= limit {
        return Err(file_too_large(current));
    }
    Ok((len as u64).min(limit - start) as usize)
}

/// Write data to the file indicated by `fd`.
///
/// Return the written size if success.
pub fn sys_write(current: &UserTaskRef, fd: i32, buf: *mut u8, len: usize) -> StarryResult<isize> {
    debug!("sys_write <= fd: {fd}, buf: {buf:p}, len: {len}");
    let file_like = get_file_like(fd)?;
    file_like.validate_write_access()?;
    file_like.validate_write_len(len)?;
    if len != 0 {
        check_access(buf as usize, len)?;
    }
    let len = write_len(current, &file_like, None, len)?;
    memfd_checks_before_stream_write(&file_like, len as u64)?;
    Ok(file_like.write(&mut VmBytes::new(current, buf.cast_const(), len))? as _)
}

pub fn sys_writev(
    current: &UserTaskRef,
    fd: i32,
    iov: *const IoVec,
    iovcnt: usize,
) -> StarryResult<isize> {
    debug!("sys_writev <= fd: {fd}, iovcnt: {iovcnt}");
    let file_like = get_file_like(fd)?;
    file_like.validate_write_access()?;
    // Check length invariants (e.g. eventfd count) before importing segment
    // data, so a count error (EINVAL) takes precedence over a bad segment
    // pointer (EFAULT), matching Linux vfs_writev / eventfd_write ordering.
    let source = IoVectorBuf::new_with_len_validator(current, iov, iovcnt, |len| {
        file_like.validate_write_len(len)
    })?;
    memfd_checks_before_stream_write(&file_like, source.byte_len() as u64)?;
    if let Some(pipe) = file_like.downcast_ref::<Pipe>() {
        // Pipe writes account for committed chunks before reporting copy faults.
        // Let available capacity bound user-memory access, including fault-in.
        return pipe.write(&mut source.into_io()).map(|n| n as _);
    }
    // Other backends still require a stable payload before publishing state.
    let data = copy_user_iov_read_buf(source)?;
    let len = write_len(current, &file_like, None, data.len())?;
    file_like.write(&mut &data[..len]).map(|n| n as _)
}

pub fn sys_lseek(fd: c_int, offset: __kernel_off_t, whence: c_int) -> StarryResult<isize> {
    debug!("sys_lseek <= {fd} {offset} {whence}");
    if matches!(
        whence as u32,
        linux_raw_sys::general::SEEK_DATA | linux_raw_sys::general::SEEK_HOLE
    ) {
        let file = File::from_fd(fd).map_err(|err| match err {
            StarryError::BadFileDescriptor => err,
            _ => StarryError::from(Errno::ESPIPE),
        })?;
        let loc = file.inner().location();
        if loc.node_type() != NodeType::RegularFile {
            return Err(StarryError::InvalidInput);
        }
        let next = loc
            .entry()
            .as_file()?
            .seek_region(
                offset as u64,
                whence as u32 == linux_raw_sys::general::SEEK_DATA,
            )?
            .ok_or(StarryError::NoSuchDeviceOrAddress)?;
        return Ok(file.inner().seek(SeekFrom::Start(next))? as isize);
    }
    let pos = match whence {
        0 => {
            if offset < 0 {
                return Err(StarryError::InvalidInput);
            }
            SeekFrom::Start(offset as _)
        }
        1 => SeekFrom::Current(offset as _),
        2 => SeekFrom::End(offset as _),
        _ => return Err(StarryError::InvalidInput),
    };
    let any_file = get_file_like(fd)?;

    // File::from_fd transparently unwraps Memfd onto its backing File, so
    // memfd fds take this branch and get regular-file seek semantics
    // (lseek, pread/pwrite, fallocate). Without it memfd would fall
    // through to ESPIPE.
    if let Ok(f) = File::from_fd(fd) {
        let off = f.inner().seek(pos)?;
        return Ok(off as _);
    }

    if let Ok(mq) = any_file.clone().downcast_arc::<MqDescriptor>() {
        return Ok(mq.seek_status(pos)? as _);
    }

    if let Ok(d) = any_file.clone().downcast_arc::<Directory>() {
        let mut position = d.position.lock();
        let new_pos = match pos {
            SeekFrom::Start(pos) => pos,
            SeekFrom::End(delta) => d
                .inner()
                .directory_end_cursor()?
                .offset()
                .checked_add_signed(delta)
                .ok_or(StarryError::InvalidInput)?,
            SeekFrom::Current(delta) => position
                .cursor
                .offset()
                .checked_add_signed(delta)
                .ok_or(StarryError::InvalidInput)?,
        };
        if new_pos > i64::MAX as u64 {
            return Err(StarryError::InvalidInput);
        }
        position.cursor = DirectoryCursor::new(new_pos);
        position.read_state = None;
        return Ok(new_pos as _);
    }

    Ok(any_file.seek(pos)? as _)
}

pub fn sys_truncate(
    current: &UserTaskRef,
    path: *const c_char,
    length: __kernel_off_t,
) -> StarryResult<isize> {
    let path = vm_load_path_string(current, path)?;
    debug!("sys_truncate <= {path:?} {length}");
    if path.is_empty() {
        return Err(StarryError::from(Errno::ENOENT));
    }
    if length < 0 {
        return Err(StarryError::InvalidInput);
    }
    let location = ax_fs_ng::vfs::current_fs_context().lock().resolve(&path)?;
    if location.node_type() == axfs_ng_vfs::NodeType::Directory {
        return Err(StarryError::IsADirectory);
    }
    if location.node_type() != axfs_ng_vfs::NodeType::RegularFile {
        return Err(StarryError::InvalidInput);
    }
    if location.is_readonly() {
        return Err(StarryError::ReadOnlyFilesystem);
    }
    if (length as u64) > u32::MAX as u64 * 4096 {
        return Err(StarryError::from(Errno::EFBIG));
    }
    // Check write permission against current credentials following the
    // same owner/group/other + root-bypass rules as faccessat2(2).
    let cred = current.as_thread().cred();
    if cred.fsuid != 0 {
        let metadata = location.metadata()?;
        let (file_uid, file_gid, file_mode) = (metadata.uid, metadata.gid, metadata.mode);
        let has_write = if cred.fsuid == file_uid {
            file_mode.contains(NodePermission::OWNER_WRITE)
        } else if cred.fsgid == file_gid || cred.groups.contains(&file_gid) {
            file_mode.contains(NodePermission::GROUP_WRITE)
        } else {
            file_mode.contains(NodePermission::OTHER_WRITE)
        };
        if !has_write {
            return Err(StarryError::from(Errno::EACCES));
        }
    }
    if length as u64 > file_size_limit(current) && length as u64 > location.len()? {
        return Err(file_too_large(current));
    }
    // Linux checks write permission before acquiring inode write access.
    let file = OpenOptions::new()
        .write(true)
        .open_loc(location)?
        .into_file()?;
    file.set_len(length as _)?;
    dnotify::child(file.location(), dnotify::MODIFY);
    Ok(0)
}

pub fn sys_ftruncate(fd: c_int, length: __kernel_off_t) -> StarryResult<isize> {
    debug!("sys_ftruncate <= {fd} {length}");
    if length < 0 {
        return Err(StarryError::InvalidInput);
    }
    let f = File::from_fd(fd).map_err(|e| {
        if matches!(e, StarryError::IsADirectory) {
            StarryError::from(Errno::EINVAL)
        } else {
            e
        }
    })?;
    // O_PATH handles do not permit file operations and must report EBADF
    // before length validation. Other non-path files opened read-only report
    // EINVAL on Linux.
    if f.inner().is_path() {
        return Err(StarryError::BadFileDescriptor);
    }
    if !f.inner().flags().contains(FileFlags::WRITE) {
        return Err(StarryError::from(Errno::EINVAL));
    }
    if (length as u64) > u32::MAX as u64 * 4096 {
        return Err(StarryError::from(Errno::EFBIG));
    }
    if let Ok(memfd) = Memfd::from_fd(fd) {
        check_growth(
            &crate::task::current_user_task(),
            memfd.inner(),
            length as u64,
        )?;
        memfd.set_len_sealed(length as u64)?;
        return Ok(0);
    }
    check_growth(&crate::task::current_user_task(), &f, length as u64)?;
    f.inner().access(FileFlags::WRITE)?.set_len(length as _)?;
    dnotify::child(f.inner().location(), dnotify::MODIFY);
    Ok(0)
}

pub fn sys_fallocate(
    fd: c_int,
    mode: u32,
    offset: __kernel_off_t,
    len: __kernel_off_t,
) -> StarryResult<isize> {
    debug!("sys_fallocate <= fd: {fd}, mode: {mode}, offset: {offset}, len: {len}");
    // Linux resolves the descriptor before entering vfs_fallocate, but range
    // and mode checks precede write access and inode-type checks after that.
    let f_like = get_file_like(fd)?;
    if offset < 0 || len <= 0 {
        return Err(StarryError::InvalidInput);
    }
    let keep_size = mode & FALLOC_FL_KEEP_SIZE != 0;
    let operation = mode & !FALLOC_FL_KEEP_SIZE;
    let supported_mode = operation == 0
        || operation == FALLOC_FL_ZERO_RANGE
        || operation == FALLOC_FL_PUNCH_HOLE && keep_size
        || operation == FALLOC_FL_COLLAPSE_RANGE && !keep_size
        || operation == FALLOC_FL_INSERT_RANGE && !keep_size;
    if !supported_mode {
        return Err(StarryError::OperationNotSupported);
    }
    let f = file_or_espipe_write(fd)?;
    let end = (offset as u64)
        .checked_add(len as u64)
        .ok_or(StarryError::from(Errno::EFBIG))?;
    // Reject sizes beyond what ext4 can represent (u32 block numbers × 4 KiB blocks).
    if end > u32::MAX as u64 * 4096 {
        return Err(StarryError::from(Errno::EFBIG));
    }
    // Plain allocation extends a sparse memfd without changing any
    // existing bytes. Only range mutations require an unsealed writer.
    if operation != 0 {
        memfd_check_write_seal(&f_like)?;
    }
    let inner = f.inner();
    let file = inner.access(FileFlags::WRITE)?;
    let old_len = file.location().len()?;
    let new_len = match operation {
        FALLOC_FL_COLLAPSE_RANGE => old_len
            .checked_sub(len as u64)
            .ok_or(StarryError::InvalidInput)?,
        FALLOC_FL_INSERT_RANGE => old_len
            .checked_add(len as u64)
            .ok_or(StarryError::from(Errno::EFBIG))?,
        _ if keep_size => old_len,
        _ => old_len.max(end),
    };
    if new_len > u32::MAX as u64 * 4096 {
        return Err(StarryError::from(Errno::EFBIG));
    }
    memfd_check_resize_seals(&f_like, old_len, new_len)?;
    check_growth(&crate::task::current_user_task(), &f, new_len)?;

    match operation {
        0 => {
            if let Ok(memfd) = Memfd::from_fd(fd) {
                if keep_size {
                    return Err(StarryError::OperationNotSupported);
                }
                if new_len != old_len {
                    memfd.set_len_sealed(new_len)?;
                }
            } else {
                let mode = if keep_size {
                    PreallocationMode::KeepSize
                } else {
                    PreallocationMode::ExtendSize
                };
                file.preallocate(offset as u64, len as u64, mode)?;
            }
        }
        FALLOC_FL_ZERO_RANGE => {
            let mode = if keep_size {
                PreallocationMode::KeepSize
            } else {
                PreallocationMode::ExtendSize
            };
            file.operate_range(
                offset as u64,
                len as u64,
                FileRangeOperation::ZeroRange(mode),
            )?;
        }
        FALLOC_FL_PUNCH_HOLE => {
            file.operate_range(offset as u64, len as u64, FileRangeOperation::PunchHole)?;
        }
        FALLOC_FL_COLLAPSE_RANGE => {
            file.operate_range(offset as u64, len as u64, FileRangeOperation::CollapseRange)?;
        }
        FALLOC_FL_INSERT_RANGE => {
            file.operate_range(offset as u64, len as u64, FileRangeOperation::InsertRange)?;
        }
        _ => unreachable!(),
    }
    Ok(0)
}

pub fn sys_fsync(fd: c_int) -> StarryResult<isize> {
    debug!("sys_fsync <= {fd}");
    let any_file = get_file_like(fd)?;
    if let Ok(memfd) = any_file.clone().downcast_arc::<Memfd>() {
        // Linux treats memfd as a regular file for fsync: a successful
        // no-op (the contents are already in memory). Forward to the
        // inner File so any future backing-store changes still hook
        // through one path.
        memfd.inner().inner().sync(false)?;
        return Ok(0);
    }
    if let Ok(f) = any_file.clone().downcast_arc::<File>() {
        f.inner().sync(false)?;
        return Ok(0);
    } else if let Ok(d) = any_file.downcast_arc::<Directory>() {
        d.inner().sync(false)?;
        return Ok(0);
    }
    Err(StarryError::from(Errno::EINVAL))
}

pub fn sys_fdatasync(fd: c_int) -> StarryResult<isize> {
    debug!("sys_fdatasync <= {fd}");
    let any_file = get_file_like(fd)?;
    if let Ok(memfd) = any_file.clone().downcast_arc::<Memfd>() {
        memfd.inner().inner().sync(true)?;
        return Ok(0);
    }
    if let Ok(f) = any_file.clone().downcast_arc::<File>() {
        f.inner().sync(true)?;
        return Ok(0);
    } else if let Ok(d) = any_file.downcast_arc::<Directory>() {
        d.inner().sync(true)?;
        return Ok(0);
    }
    Err(StarryError::from(Errno::EINVAL))
}

pub fn sys_sync_file_range(fd: c_int, offset: i64, nbytes: i64, flags: u32) -> StarryResult<isize> {
    debug!("sys_sync_file_range <= fd: {fd}, flags: {flags:#x}");
    const SYNC_FILE_RANGE_WAIT_BEFORE: u32 = 1;
    const SYNC_FILE_RANGE_WRITE: u32 = 2;
    const SYNC_FILE_RANGE_WAIT_AFTER: u32 = 4;
    const SYNC_FILE_RANGE_ALL: u32 =
        SYNC_FILE_RANGE_WAIT_BEFORE | SYNC_FILE_RANGE_WRITE | SYNC_FILE_RANGE_WAIT_AFTER;
    // Linux resolves the descriptor before validating range arguments and
    // flags, so an invalid descriptor takes precedence over EINVAL.
    let any = get_file_like(fd)?;
    if offset < 0 || nbytes < 0 {
        return Err(StarryError::from(Errno::EINVAL));
    }
    if (flags & !SYNC_FILE_RANGE_ALL) != 0 {
        return Err(StarryError::from(Errno::EINVAL));
    }
    if let Some(file) = any.downcast_ref::<File>() {
        if file.inner().location().node_type() != NodeType::RegularFile {
            return Err(Errno::ESPIPE.into());
        }
        let end = if nbytes == 0 {
            i64::MAX
        } else {
            offset
                .checked_add(nbytes)
                .ok_or(StarryError::InvalidInput)?
        };
        // Page writeback is synchronous. Waiting alone should serialize
        // against in-flight writeback without initiating new I/O.
        if let ax_fs_ng::vfs::FileBackend::Cached(cache) = file.inner().backend()? {
            if flags & SYNC_FILE_RANGE_WRITE != 0 {
                let first = (offset as u64 / 4096).min(u32::MAX as u64) as u32;
                let last = (end as u64).div_ceil(4096).min(u32::MAX as u64) as u32;
                let pages = cache.dirty_pages_in_range(first, last)?;
                cache.writeback_pages(&pages)?;
            } else if flags != 0 {
                cache.wait_for_writeback();
            }
        }
    } else if any.downcast_ref::<Directory>().is_none() && any.downcast_ref::<Memfd>().is_none() {
        return Err(Errno::ESPIPE.into());
    }
    Ok(0)
}

pub fn sys_readahead(fd: c_int, offset: i64, count: usize) -> StarryResult<isize> {
    let any = get_file_like(fd)?;
    use linux_raw_sys::general::{O_ACCMODE, O_PATH, O_WRONLY};
    if any.open_flags() & O_ACCMODE == O_WRONLY || any.open_flags() & O_PATH != 0 {
        return Err(StarryError::BadFileDescriptor);
    }
    let file = File::from_fd(fd).map_err(|_| StarryError::InvalidInput)?;
    let backend = file.inner().access(FileFlags::READ)?;
    if !matches!(
        backend.location().node_type(),
        NodeType::RegularFile | NodeType::BlockDevice
    ) {
        return Err(StarryError::InvalidInput);
    }
    if let ax_fs_ng::vfs::FileBackend::Cached(cache) = file.file_mmap()?.0 {
        cache.advise_willneed(offset as u64, count as u64);
    }
    Ok(0)
}

pub fn sys_fadvise64(
    fd: c_int,
    offset: __kernel_off_t,
    len: __kernel_off_t,
    advice: u32,
) -> StarryResult<isize> {
    debug!("sys_fadvise64 <= fd: {fd}, offset: {offset}, len: {len}, advice: {advice}");
    // Validate fd first: invalid/closed → EBADF, non-file/non-dir → ESPIPE.
    // Linux fadvise64 accepts regular files, directories, and memfd fds
    // (advisory hint).
    let f = get_file_like(fd)?;
    if f.downcast_ref::<File>().is_none()
        && f.downcast_ref::<Directory>().is_none()
        && f.downcast_ref::<Memfd>().is_none()
    {
        return Err(StarryError::from(Errno::ESPIPE));
    }
    if len < 0 {
        return Err(StarryError::InvalidInput);
    }
    if advice > 5 {
        return Err(StarryError::InvalidInput);
    }
    if matches!(advice, 3 | 4)
        && let Ok(file) = File::from_fd(fd)
        && let ax_fs_ng::vfs::FileBackend::Cached(cache) = file.file_mmap()?.0
    {
        let start = offset as u64;
        let count = if len == 0 { u64::MAX } else { len as u64 };
        if advice == 3 {
            cache.advise_willneed(start, count);
        } else if advice == 4 && !cache.in_memory() && start < cache.len() {
            let end = start.saturating_add(count).min(cache.len());
            let last = if end == cache.len() {
                end.div_ceil(4096)
            } else {
                end / 4096
            };
            let first = start.div_ceil(4096);
            if first < last {
                let _ =
                    cache.invalidate_clean_pages(first as u32, last.min(u32::MAX as u64) as u32);
            }
        }
    }
    Ok(0)
}

pub fn sys_pread64(
    current: &UserTaskRef,
    fd: c_int,
    buf: *mut u8,
    len: usize,
    offset: __kernel_off_t,
) -> StarryResult<isize> {
    // Linux validates the signed offset before resolving the descriptor.  In
    // particular, pread64(-1, ..., -1) returns EINVAL rather than EBADF.
    if offset < 0 {
        return Err(StarryError::InvalidInput);
    }
    let f = file_or_espipe(fd)?;
    let read = f
        .inner()
        .read_at(VmBytesMut::new(current, buf, len), offset as _)?;
    if read > 0 {
        dnotify::child(f.inner().location(), dnotify::ACCESS);
    }
    Ok(read as _)
}

pub fn sys_pwrite64(
    current: &UserTaskRef,
    fd: c_int,
    buf: *const u8,
    len: usize,
    offset: __kernel_off_t,
) -> StarryResult<isize> {
    if offset < 0 {
        return Err(StarryError::InvalidInput);
    }
    // Route memfd fds through the seal-aware `Memfd::write_at` so
    // `F_SEAL_WRITE`/`F_SEAL_GROW` apply to offset writes the same
    // as they do to seq writes; otherwise `pwrite64` would silently
    // bypass the seal by writing straight to the inner file.
    if let Ok(memfd) = Memfd::from_fd(fd) {
        get_file_like(fd)?.validate_write_access()?;
        if len == 0 {
            return Ok(0);
        }
        check_access(buf as usize, len)?;
        memfd.check_write_seal()?;
        let len = write_len(current, &get_file_like(fd)?, Some(offset as u64), len)?;
        let data = copy_user_read_buf(current, buf, len)?;
        let write = memfd.write_at(data.as_slice(), offset as u64)?;
        return Ok(write as _);
    }
    let f = file_or_espipe_write(fd)?;
    if len == 0 {
        // Linux: 0-byte pwrite is a no-op and must not fail with F_SEAL_WRITE.
        return Ok(0);
    }
    let file_like = get_file_like(fd)?;
    check_access(buf as usize, len)?;
    let offset = if f.append() {
        f.inner().location().len()? as i64
    } else {
        offset
    };
    let len = write_len(current, &file_like, Some(offset as u64), len)?;
    memfd_checks_before_write_at(&file_like, offset as u64, len as u64)?;
    let data = copy_user_read_buf(current, buf, len)?;
    let write = if f.append() {
        f.inner()
            .access(FileFlags::WRITE)?
            .append(data.as_slice())?
            .0
    } else {
        f.inner().write_at(data.as_slice(), offset as _)?
    };
    if write > 0 {
        dnotify::child(f.inner().location(), dnotify::MODIFY);
    }
    Ok(write as _)
}

pub fn sys_preadv(
    current: &UserTaskRef,
    fd: c_int,
    iov: *const IoVec,
    iovcnt: usize,
    pos_l: __kernel_off_t,
    pos_h: usize,
) -> StarryResult<isize> {
    let offset = offset_from_hilo(pos_l, pos_h);
    // preadv (unlike preadv2) does not accept offset=-1; reject negative offsets.
    if offset < 0 {
        return Err(StarryError::InvalidInput);
    }
    sys_preadv2(current, fd, iov, iovcnt, offset, 0, 0)
}

pub fn sys_pwritev(
    current: &UserTaskRef,
    fd: c_int,
    iov: *const IoVec,
    iovcnt: usize,
    pos_l: __kernel_off_t,
    pos_h: usize,
) -> StarryResult<isize> {
    let offset = offset_from_hilo(pos_l, pos_h);
    // pwritev (unlike pwritev2) does not accept offset=-1; reject negative offsets.
    if offset < 0 {
        return Err(StarryError::InvalidInput);
    }
    sys_pwritev2(current, fd, iov, iovcnt, offset, 0, 0)
}

/// Validate preadv2/pwritev2 flags.
/// A read can opt in to cache-only IO. Other flags require backend support.
fn validate_rwf_flags(flags: u32) -> StarryResult<()> {
    if flags != 0 {
        return Err(StarryError::OperationNotSupported);
    }
    Ok(())
}

pub fn sys_preadv2(
    current: &UserTaskRef,
    fd: c_int,
    iov: *const IoVec,
    iovcnt: usize,
    pos_l: __kernel_off_t,
    pos_h: usize,
    flags: u32,
) -> StarryResult<isize> {
    let offset = offset_from_hilo(pos_l, pos_h);
    debug!("sys_preadv2 <= fd: {fd}, iovcnt: {iovcnt}, offset: {offset}, flags: {flags}");
    const RWF_NOWAIT: u32 = 8;
    validate_rwf_flags(flags & !RWF_NOWAIT)?;
    if offset < -1 {
        return Err(StarryError::InvalidInput);
    }
    let mut io_buf = IoVectorBuf::new(current, iov, iovcnt)?.into_io();
    if flags & RWF_NOWAIT != 0 {
        let file = file_or_espipe(fd)?;
        let n = file
            .inner()
            .read_nowait(io_buf, (offset >= 0).then_some(offset as u64))?;
        if n != 0 {
            dnotify::child(file.inner().location(), dnotify::ACCESS);
        }
        return Ok(n as _);
    }
    if offset == -1 {
        // offset == -1: use current file position (like readv)
        let f = get_file_like(fd)?;
        f.read(&mut io_buf).map(|n| n as _)
    } else {
        let f = file_or_espipe(fd)?;
        let read = f.inner().read_at(io_buf, offset as _)?;
        if read > 0 {
            dnotify::child(f.inner().location(), dnotify::ACCESS);
        }
        Ok(read as _)
    }
}

pub fn sys_pwritev2(
    current: &UserTaskRef,
    fd: c_int,
    iov: *const IoVec,
    iovcnt: usize,
    pos_l: __kernel_off_t,
    pos_h: usize,
    flags: u32,
) -> StarryResult<isize> {
    let offset = offset_from_hilo(pos_l, pos_h);
    debug!("sys_pwritev2 <= fd: {fd}, iovcnt: {iovcnt}, offset: {offset}, flags: {flags}");
    validate_rwf_flags(flags)?;
    if offset < -1 {
        return Err(StarryError::InvalidInput);
    }
    if offset == -1 {
        // offset == -1: use current file position (like writev)
        let file_like = get_file_like(fd)?;
        file_like.validate_write_access()?;
        let source = IoVectorBuf::new_with_len_validator(current, iov, iovcnt, |len| {
            file_like.validate_write_len(len)
        })?;
        memfd_checks_before_stream_write(&file_like, source.byte_len() as u64)?;
        let data = copy_user_iov_read_buf(source)?;
        let len = write_len(current, &file_like, None, data.len())?;
        file_like.write(&mut &data[..len]).map(|n| n as _)
    } else {
        let file_like = get_file_like(fd)?;
        let file = positioned_write_file(&file_like)?;
        let offset = if file.append() {
            file.inner().location().len()? as i64
        } else {
            offset
        };
        let source = IoVectorBuf::new(current, iov, iovcnt)?;
        let len = write_len(current, &file_like, Some(offset as u64), source.byte_len())?;
        if let Some(memfd) = file_like.downcast_ref::<Memfd>() {
            // Route memfd offset writes through the seal-aware path.
            if source.byte_len() != 0 {
                memfd.check_write_seal()?;
            }
            let data = copy_user_iov_read_buf(source)?;
            Ok(memfd.write_at(&data[..len], offset as u64)? as _)
        } else {
            memfd_checks_before_write_at(&file_like, offset as u64, source.byte_len() as u64)?;
            let data = copy_user_iov_read_buf(source)?;
            let write = if file.append() {
                file.inner()
                    .access(FileFlags::WRITE)?
                    .append(&data[..len])?
                    .0
            } else {
                file.inner().write_at(&data[..len], offset as _)?
            };
            if write > 0 {
                dnotify::child(file.inner().location(), dnotify::MODIFY);
            }
            Ok(write as _)
        }
    }
}

fn copy_user_read_buf(current: &UserTaskRef, buf: *const u8, len: usize) -> StarryResult<Vec<u8>> {
    if len == 0 {
        return Ok(Vec::new());
    }
    prepare_user_read(current, buf as usize, len)?;
    UserConstPtr::<u8>::from(buf).read_slice(current, len)
}

fn copy_user_iov_read_buf(source: IoVectorBuf<'_>) -> StarryResult<Vec<u8>> {
    source.prepare_read()?;
    let mut src = source.into_io();
    let len = src.remaining();
    let mut data = Vec::new();
    data.try_reserve_exact(len)
        .map_err(|_| StarryError::NoMemory)?;
    data.resize(len, 0);
    src.read_exact(&mut data)?;
    Ok(data)
}

enum SendFile {
    Direct(Arc<dyn FileLike>),
    /// `*mut u64` is the user offset pointer; the `u64` is the kernel file position (not written
    /// back to userspace until a corresponding destination write succeeds).
    /// A null input pointer means the caller owns the locked file cursor.
    Offset(Arc<File>, *mut u64, u64),
    /// Memfd output with an explicit offset. Routed through
    /// `Memfd::write_at` so `F_SEAL_WRITE` / `F_SEAL_GROW` are enforced
    /// the same way as `pwrite`; the plain `Offset` variant unwraps the
    /// memfd to its inner `File` and would silently bypass the seal
    /// check by calling `File::write_at` directly.
    OffsetMemfd(Arc<crate::file::memfd::Memfd>, *mut u64),
}

/// Build the `SendFile` for the *output* end of sendfile / copy_file_range /
/// splice with an explicit offset. When the fd points at a memfd, route
/// writes through the seal-aware [`crate::file::memfd::Memfd`] wrapper
/// instead of unwrapping it to its inner `File` (which would bypass
/// `F_SEAL_WRITE` and `F_SEAL_GROW`).
fn send_offset_out(current: &UserTaskRef, fd: c_int, offset: *mut u64) -> StarryResult<SendFile> {
    let fl = get_file_like(fd)?;
    if let Ok(memfd) = fl.clone().downcast_arc::<crate::file::memfd::Memfd>() {
        return Ok(SendFile::OffsetMemfd(memfd, offset));
    }
    Ok(SendFile::Offset(
        File::from_fd(fd)?,
        offset,
        offset.vm_read(current)?,
    ))
}

impl SendFile {
    fn has_data(&self) -> bool {
        match self {
            SendFile::Direct(file) => file.poll(),
            SendFile::Offset(file, ..) => file.poll(),
            SendFile::OffsetMemfd(memfd, ..) => memfd.poll(),
        }
        .contains(IoEvents::IN)
    }

    fn read(&mut self, current: &UserTaskRef, mut buf: &mut [u8]) -> StarryResult<usize> {
        match self {
            SendFile::Direct(file) => file.read(&mut buf),
            SendFile::Offset(file, _, pos) => Ok(file.inner().read_at(&mut buf, *pos)?),
            SendFile::OffsetMemfd(memfd, offset) => {
                let off = offset.vm_read(current)?;
                let bytes_read = memfd.inner().inner().read_at(&mut buf, off)?;
                offset.vm_write(current, off + bytes_read as u64)?;
                Ok(bytes_read)
            }
        }
    }

    fn write(&mut self, current: &UserTaskRef, mut buf: &[u8]) -> StarryResult<usize> {
        match self {
            SendFile::Direct(file) => {
                buf = &buf[..write_len(current, file, None, buf.len())?];
                super::memfd::memfd_checks_before_stream_write(file, buf.len() as u64)?;
                file.write(&mut buf)
            }
            SendFile::Offset(file, user, pos) => {
                let file_like: Arc<dyn FileLike> = file.clone();
                buf = &buf[..write_len(current, &file_like, Some(*pos), buf.len())?];
                super::memfd::memfd_checks_before_write_at(&file_like, *pos, buf.len() as u64)?;
                let bytes_written = file.inner().write_at(buf, *pos)?;
                *pos += bytes_written as u64;
                user.vm_write(current, *pos)?;
                Ok(bytes_written)
            }
            SendFile::OffsetMemfd(memfd, offset) => {
                let off = offset.vm_read(current)?;
                let file_like: Arc<dyn FileLike> = memfd.clone();
                buf = &buf[..write_len(current, &file_like, Some(off), buf.len())?];
                let bytes_written = memfd.write_at(buf, off)?;
                offset.vm_write(current, off + bytes_written as u64)?;
                Ok(bytes_written)
            }
        }
    }
}

fn do_send(
    current: &UserTaskRef,
    mut src: SendFile,
    mut dst: SendFile,
    len: usize,
    nonblock: bool,
) -> StarryResult<usize> {
    let mut buf = vec![0; 0x1000];
    let mut total_written = 0;
    let mut remaining = len;

    while remaining > 0 {
        if !src.has_data() {
            if total_written > 0 {
                break;
            }
            // splice(2) SPLICE_F_NONBLOCK: if the operation would block on the
            // source (e.g. an empty pipe) and nothing has been transferred yet,
            // fail with EAGAIN instead of blocking on the read below. Without
            // this flag the read blocks, matching Linux's default splice.
            if nonblock {
                return Err(StarryError::WouldBlock);
            }
        }
        let to_read = buf.len().min(remaining);
        let bytes_read = match src.read(current, &mut buf[..to_read]) {
            Ok(n) => n,
            Err(StarryError::WouldBlock) if total_written > 0 => break,
            Err(e) => return Err(e),
        };
        if bytes_read == 0 {
            break;
        }

        let bytes_written = match dst.write(current, &buf[..bytes_read]) {
            Ok(n) => n,
            // Socket send buffer full after partial progress: return what we
            // managed to transfer so far rather than propagating EAGAIN.
            // Linux sendfile(2) semantics: return the count of bytes written
            // when a short write happens, NOT -EAGAIN.
            Err(StarryError::WouldBlock) if total_written > 0 => break,
            Err(e) => return Err(e),
        };
        // Advance source offset by bytes actually transferred (partial dst.write
        // must not skip unread source data).
        if let SendFile::Offset(_, user, pos) = &mut src {
            *pos += bytes_written as u64;
            if !user.is_null() {
                user.vm_write(current, *pos)?;
            }
        }
        total_written += bytes_written;
        remaining -= bytes_written;

        if bytes_written < bytes_read {
            break;
        }
    }

    Ok(total_written)
}

pub fn sys_sendfile(
    current: &UserTaskRef,
    out_fd: c_int,
    in_fd: c_int,
    offset: *mut u64,
    len: usize,
) -> StarryResult<isize> {
    debug!(
        "sys_sendfile <= out_fd: {}, in_fd: {}, offset: {}, len: {}",
        out_fd,
        in_fd,
        !offset.is_null(),
        len
    );
    let out_file = get_file_like(out_fd)?;
    out_file.validate_write_access()?;
    let input = File::from_fd(in_fd)?;
    input.inner().access(FileFlags::READ)?;
    if (out_file.open_flags() & O_APPEND) != 0 {
        return Err(StarryError::InvalidInput);
    }

    // Reading through Direct consumes the input before a full socket can
    // return EAGAIN. Keep the shared cursor unchanged on a rejected send
    // and advance it only by the returned count on a short transfer.
    if offset.is_null()
        && out_file.is::<crate::file::Socket>()
        && out_file.nonblocking()
        && let Some(result) = input.inner().transfer_from_position(|pos| {
            do_send(
                current,
                SendFile::Offset(input.clone(), offset, pos),
                SendFile::Direct(out_file.clone()),
                len,
                false,
            )
        })
    {
        let written = result?;
        if written != 0 {
            dnotify::child(input.inner().location(), dnotify::ACCESS);
        }
        return Ok(written as isize);
    }

    let src: SendFile = if !offset.is_null() {
        let pos = offset.vm_read(current)?;

        if pos > i64::MAX as u64 {
            return Err(StarryError::InvalidInput);
        }

        // Linux copies the offset back even on a zero-byte transfer.
        offset.vm_write(current, pos)?;
        SendFile::Offset(input, offset, pos)
    } else {
        SendFile::Direct(get_file_like(in_fd)?)
    };

    let dst: SendFile = SendFile::Direct(out_file);

    do_send(current, src, dst, len, false).map(|n: usize| n as _)
}

pub fn sys_copy_file_range(
    current: &UserTaskRef,
    fd_in: c_int,
    off_in: *mut u64,
    fd_out: c_int,
    off_out: *mut u64,
    len: usize,
    flags: u32,
) -> StarryResult<isize> {
    debug!(
        "sys_copy_file_range <= fd_in: {}, off_in: {}, fd_out: {}, off_out: {}, len: {}, flags: {}",
        fd_in,
        !off_in.is_null(),
        fd_out,
        !off_out.is_null(),
        len,
        flags
    );

    if flags != 0 {
        return Err(StarryError::InvalidInput);
    }

    if len > isize::MAX as usize {
        return Err(StarryError::from(Errno::EOVERFLOW));
    }

    let remap = |e| match e {
        StarryError::BadFileDescriptor | StarryError::IsADirectory => e,
        _ => StarryError::InvalidInput,
    };

    let file_in = File::from_fd(fd_in).map_err(remap)?;
    let file_out = File::from_fd(fd_out).map_err(remap)?;

    let meta_in = file_in.inner().location().metadata()?;
    let meta_out = file_out.inner().location().metadata()?;

    if meta_in.node_type == NodeType::Directory || meta_out.node_type == NodeType::Directory {
        return Err(StarryError::IsADirectory);
    }

    if meta_in.node_type != NodeType::RegularFile || meta_out.node_type != NodeType::RegularFile {
        return Err(StarryError::InvalidInput);
    }

    if file_out.inner().access(FileFlags::APPEND).is_ok() {
        return Err(StarryError::BadFileDescriptor);
    }

    let pos_in = if off_in.is_null() {
        file_in.inner().seek(SeekFrom::Current(0))?
    } else {
        off_in.vm_read(current)?
    };

    let pos_out = if off_out.is_null() {
        file_out.inner().seek(SeekFrom::Current(0))?
    } else {
        off_out.vm_read(current)?
    };

    file_in.inner().access(FileFlags::READ)?;
    file_out.inner().access(FileFlags::WRITE)?;
    file_out.inner().location().check_inode_mutation(false)?;
    if pos_in > i64::MAX as u64 || pos_out > i64::MAX as u64 {
        return Err(StarryError::InvalidInput);
    }
    if pos_out
        .checked_add(len as u64)
        .is_none_or(|end| end > i64::MAX as u64)
    {
        return Err(Errno::EFBIG.into());
    }
    let len = len.min(meta_in.size.saturating_sub(pos_in) as usize);
    if len > 0 && pos_out >= file_size_limit(current) {
        return Err(file_too_large(current));
    }
    let len = len.min(file_size_limit(current).saturating_sub(pos_out) as usize);
    if len > 0 && meta_in.device == meta_out.device && meta_in.inode == meta_out.inode {
        let copy_last = (len as u64)
            .checked_sub(1)
            .ok_or(StarryError::InvalidInput)?;

        let in_end = pos_in
            .checked_add(copy_last)
            .ok_or(StarryError::InvalidInput)?;

        let out_end = pos_out
            .checked_add(copy_last)
            .ok_or(StarryError::InvalidInput)?;

        if in_end >= pos_out && pos_in <= out_end {
            return Err(StarryError::InvalidInput);
        }
    }

    let src: SendFile = if !off_in.is_null() {
        SendFile::Offset(file_in, off_in, pos_in)
    } else {
        SendFile::Direct(file_in)
    };

    let dst: SendFile = if !off_out.is_null() {
        send_offset_out(current, fd_out, off_out)?
    } else {
        SendFile::Direct(get_file_like(fd_out)?)
    };

    let copied = do_send(current, src, dst, len, false)?;
    if copied != 0 {
        // Both descriptors may stay open after a copy. Publish the
        // timestamps now, including positional copies through write_at.
        let now = ax_runtime::hal::time::wall_time();
        let _ = file_out
            .inner()
            .location()
            .update_metadata(axfs_ng_vfs::MetadataUpdate {
                mtime: Some(now),
                ..Default::default()
            });
    }
    Ok(copied as isize)
}

const SPLICE_F_MOVE: u32 = 0x01;
const SPLICE_F_NONBLOCK: u32 = 0x02;
const SPLICE_F_MORE: u32 = 0x04;
const SPLICE_F_GIFT: u32 = 0x08;
const SPLICE_F_ALL: u32 = SPLICE_F_MOVE | SPLICE_F_NONBLOCK | SPLICE_F_MORE | SPLICE_F_GIFT;

pub fn sys_tee(fd_in: c_int, fd_out: c_int, len: usize, flags: u32) -> StarryResult<isize> {
    if flags & !SPLICE_F_ALL != 0 {
        return Err(StarryError::InvalidInput);
    }
    let src = get_file_like(fd_in)?;
    let dst = get_file_like(fd_out)?;
    let src = src
        .downcast_ref::<Pipe>()
        .ok_or(StarryError::InvalidInput)?;
    let dst = dst
        .downcast_ref::<Pipe>()
        .ok_or(StarryError::InvalidInput)?;
    Ok(src.transfer(dst, len, flags & SPLICE_F_NONBLOCK != 0, false)? as _)
}

pub fn sys_vmsplice(
    current: &UserTaskRef,
    fd: c_int,
    iov: *const IoVec,
    count: usize,
    flags: u32,
) -> StarryResult<isize> {
    if flags & !SPLICE_F_ALL != 0 {
        return Err(StarryError::InvalidInput);
    }
    let file = get_file_like(fd)?;
    let pipe = file
        .downcast_ref::<Pipe>()
        .ok_or(StarryError::BadFileDescriptor)?;
    let vec = IoVectorBuf::new(current, iov, count)?;
    if vec.byte_len() == 0 {
        return Ok(0);
    }
    let nowait = flags & SPLICE_F_NONBLOCK != 0;
    if pipe.is_write() {
        Ok(pipe.splice_write(&mut vec.into_io(), nowait)? as _)
    } else {
        Ok(pipe.splice_read(&mut vec.into_io(), nowait)? as _)
    }
}

pub fn sys_splice(
    current: &UserTaskRef,
    fd_in: c_int,
    off_in: *mut i64,
    fd_out: c_int,
    off_out: *mut i64,
    len: usize,
    flags: u32,
) -> StarryResult<isize> {
    debug!(
        "sys_splice <= fd_in: {}, off_in: {}, fd_out: {}, off_out: {}, len: {}, flags: {}",
        fd_in,
        !off_in.is_null(),
        fd_out,
        !off_out.is_null(),
        len,
        flags
    );

    // 1. 先检查明显非法 fd。
    if DummyFd::from_fd(fd_in).is_ok() || DummyFd::from_fd(fd_out).is_ok() {
        return Err(StarryError::BadFileDescriptor);
    }

    // 2. 检查 flags。未知 flag 返回 EINVAL。
    if flags & !SPLICE_F_ALL != 0 {
        return Err(StarryError::InvalidInput);
    }

    // 3. 防止最终 usize -> isize 溢出。
    if len > isize::MAX as usize {
        return Err(StarryError::InvalidInput);
    }

    // 4. 先识别 pipe。
    let in_pipe = Pipe::from_fd(fd_in).ok();
    let out_pipe = Pipe::from_fd(fd_out).ok();

    // 如果不是 pipe，先确认它至少是合法 file_like。
    // 这样 bad fd 会优先返回 EBADF，而不是被下面的 no-pipe 误判成 EINVAL。
    let in_file = if in_pipe.is_none() {
        Some(get_file_like(fd_in).map_err(|_| StarryError::BadFileDescriptor)?)
    } else {
        None
    };

    let out_file = if out_pipe.is_none() {
        Some(get_file_like(fd_out).map_err(|_| StarryError::BadFileDescriptor)?)
    } else {
        None
    };
    // splice 要求至少一端是 pipe。
    if in_pipe.is_none() && out_pipe.is_none() {
        return Err(StarryError::InvalidInput);
    }

    // 5. pipe 对应的 offset 必须是 NULL，否则返回 ESPIPE。
    if in_pipe.is_some() && !off_in.is_null() {
        return Err(StarryError::from(Errno::ESPIPE));
    }

    if out_pipe.is_some() && !off_out.is_null() {
        return Err(StarryError::from(Errno::ESPIPE));
    }

    // 6. 检查 pipe 方向。
    match &in_pipe {
        Some(pipe) if !pipe.is_read() => return Err(StarryError::BadFileDescriptor),
        _ => {}
    }

    match &out_pipe {
        Some(pipe) if !pipe.is_write() => return Err(StarryError::BadFileDescriptor),
        _ => {}
    }

    if let (Some(src), Some(dst)) = (&in_pipe, &out_pipe) {
        return Ok(src.transfer(dst, len, flags & SPLICE_F_NONBLOCK != 0, true)? as _);
    }
    // Objects with record-oriented read/write (eventfd, perf, BPF,
    // etc.) have no byte-stream splice operation. Reject them before
    // waiting on or draining the pipe.
    for file in in_file.iter().chain(out_file.iter()) {
        if !file.is::<File>()
            && !file.is::<Memfd>()
            && !file.is::<MountTableFile>()
            && !file.is::<crate::file::Socket>()
        {
            return Err(StarryError::InvalidInput);
        }
    }
    if let Some(f) = &in_file {
        if f.is::<Directory>() {
            return Err(StarryError::InvalidInput);
        }
        if let Some(file) = f.downcast_ref::<File>() {
            file.inner().access(FileFlags::READ)?;
        }
    }
    if let Some(f) = &out_file {
        f.validate_write_access()?;
    }
    // 8. 读取 off_in。到这里时，如果 off_in 非空，fd_in 一定不是 pipe
    let in_pos = if !off_in.is_null() {
        let pos = off_in.vm_read(current)?;
        if pos < 0 {
            return Err(StarryError::InvalidInput);
        }
        Some(pos as u64)
    } else {
        None
    };

    // 9. 读取 off_out。
    // 到这里时，如果 off_out 非空，fd_out 一定不是 pipe。
    let out_pos = if !off_out.is_null() {
        let pos = off_out.vm_read(current)?;
        if pos < 0 {
            return Err(StarryError::InvalidInput);
        }
        Some(pos as u64)
    } else {
        None
    };

    // 10. 输出目标不能是 O_APPEND。注意要覆盖 off_out 为 NULL 和非 NULL 两种情况。
    match File::from_fd(fd_out) {
        Ok(file) if file.inner().access(FileFlags::APPEND).is_ok() => {
            return Err(StarryError::InvalidInput);
        }
        _ => {}
    }

    // 11. 构造输入端。
    let src = if let Some(pos) = in_pos {
        SendFile::Offset(File::from_fd(fd_in)?, off_in.cast(), pos)
    } else if let Some(file) = in_file {
        SendFile::Direct(file)
    } else {
        SendFile::Direct(get_file_like(fd_in)?)
    };
    // 12. 构造输出端。
    let dst: SendFile = if out_pos.is_some() {
        // Route memfd output through the seal-aware wrapper rather
        // than `File::from_fd`'s auto-unwrap.
        send_offset_out(current, fd_out, off_out.cast())?
    } else {
        let f = if let Some(file) = out_file {
            file
        } else {
            get_file_like(fd_out)?
        };

        SendFile::Direct(f)
    };

    let n = do_send(current, src, dst, len, flags & SPLICE_F_NONBLOCK != 0).map_err(|e| {
        if out_pipe.is_some() && e.linux_errno() == Errno::ENOTCONN {
            StarryError::InvalidInput
        } else {
            e
        }
    })?;

    isize::try_from(n).map_err(|_| StarryError::InvalidInput)
}

#[cfg(all(test, not(axtest)))]
fn io_rwf_flags_validation_rules_hold_for_test() -> bool {
    // validate_rwf_flags: only flags==0 is accepted.
    validate_rwf_flags(0).is_ok()
        && validate_rwf_flags(1).is_err()
        && validate_rwf_flags(u32::MAX).is_err()
}

#[cfg(all(test, not(axtest)))]
fn io_offset_from_hilo_rules_hold_for_test() -> bool {
    // Test offset_from_hilo function
    // On 64-bit, offset_from_hilo should return pos_l directly
    let result = offset_from_hilo(1000, 0);
    assert!(result == 1000);

    let neg_result = offset_from_hilo(-1, 0);
    assert!(neg_result == -1);

    true
}

#[cfg(all(test, not(axtest)))]
mod tests {
    #[test]
    fn io_rwf_flags_validation_rules_hold() {
        assert!(super::io_rwf_flags_validation_rules_hold_for_test());
    }

    #[test]
    fn io_offset_from_hilo_rules_hold() {
        assert!(super::io_offset_from_hilo_rules_hold_for_test());
    }
}
