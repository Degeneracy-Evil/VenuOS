//! Legacy F_NOTIFY watches follow the directory inode across renames.
//! Closing a descriptor cancels only the calling owner's registration.
use alloc::{
    sync::{Arc, Weak},
    vec::Vec,
};
use core::sync::atomic::{AtomicBool, Ordering};

use axfs_ng_vfs::Location;
use linux_raw_sys::general::O_PATH;
use starry_signal::{SignalInfo, Signo};

use super::{Directory, FileLike, InodeKey};
use crate::{
    StarryError, StarryResult,
    sync::Mutex,
    task::{PidIdentityId, ProcessData, current_user_task, send_signal_to_process_data},
};

pub(crate) const ACCESS: u32 = 1;
pub(crate) const MODIFY: u32 = 2;
pub(crate) const CREATE: u32 = 4;
pub(crate) const DELETE: u32 = 8;
const RENAME: u32 = 16;
const ATTRIB: u32 = 32;
const MULTISHOT: u32 = 1 << 31;

struct Watch {
    key: InodeKey,
    dir: Weak<Directory>,
    owner: PidIdentityId,
    target: Weak<ProcessData>,
    fd: i32,
    mask: u32,
}

static WATCHES: Mutex<Vec<Watch>> = Mutex::new(Vec::new());
static ACTIVE: AtomicBool = AtomicBool::new(false);

impl Directory {
    pub(crate) fn notify_signal(&self, value: Option<usize>) -> StarryResult<isize> {
        if self.open_flags() & O_PATH != 0 {
            return Err(StarryError::BadFileDescriptor);
        }
        if let Some(value) = value {
            let signo = u8::try_from(value).map_err(|_| StarryError::InvalidInput)?;
            if signo != 0 && Signo::from_repr(signo).is_none() {
                return Err(StarryError::InvalidInput);
            }
            self.notify_signo.store(signo, Ordering::Release);
            Ok(0)
        } else {
            Ok(self.notify_signo.load(Ordering::Acquire) as _)
        }
    }
}

pub(crate) fn register(fd: i32, mask: u32) -> StarryResult<isize> {
    let dir = Directory::from_fd(fd)?;
    if dir.open_flags() & O_PATH != 0 {
        return Err(StarryError::BadFileDescriptor);
    }
    let task = current_user_task();
    let proc = &task.as_thread().proc_data;
    let owner = proc.identity().id();
    if mask & !MULTISHOT == 0 {
        close(&dir, owner);
        return Ok(0);
    }
    let key = InodeKey::for_location(dir.inner());
    let mut watches = WATCHES.lock();
    // Publish before rechecking the descriptor so concurrent close either
    // observes the registration or removes the fd before this lookup.
    ACTIVE.store(true, Ordering::Release);
    if !Directory::from_fd(fd).is_ok_and(|now| Arc::ptr_eq(&dir, &now)) {
        ACTIVE.store(!watches.is_empty(), Ordering::Release);
        return Err(StarryError::BadFileDescriptor);
    }
    watches.retain(|w| w.dir.strong_count() != 0 && w.target.strong_count() != 0);
    if let Some(w) = watches
        .iter_mut()
        .find(|w| w.owner == owner && w.dir.as_ptr() == Arc::as_ptr(&dir))
    {
        w.mask |= mask;
        w.fd = fd;
    } else {
        watches.push(Watch {
            key,
            dir: Arc::downgrade(&dir),
            owner,
            target: Arc::downgrade(proc),
            fd,
            mask,
        });
    }
    Ok(0)
}

pub(super) fn close(dir: &Directory, owner: PidIdentityId) {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let mut watches = WATCHES.lock();
    watches.retain(|w| w.owner != owner || !core::ptr::eq(w.dir.as_ptr(), dir));
    ACTIVE.store(!watches.is_empty(), Ordering::Release);
}

pub(crate) fn child(loc: &Location, event: u32) {
    use linux_raw_sys::general::{IN_ACCESS, IN_ATTRIB, IN_CREATE, IN_MODIFY};
    super::inotify::change(
        loc,
        match event {
            ACCESS => IN_ACCESS,
            MODIFY => IN_MODIFY,
            CREATE => IN_CREATE,
            ATTRIB => IN_ATTRIB,
            _ => return,
        },
    );
    if ACTIVE.load(Ordering::Acquire)
        && let Some(parent) = loc.parent()
    {
        notify(&parent, event);
    }
}

/// An attribute change names the entry in its parent and also the watched
/// directory itself. Moves do not have this second DN_ATTRIB event.
pub(crate) fn attrib(loc: &Location) {
    child(loc, ATTRIB);
    if loc.node_type() == axfs_ng_vfs::NodeType::Directory {
        notify(loc, ATTRIB);
    }
}

pub(crate) fn renamed(from: &Location, to: &Location, same_name: bool, exchange: bool) {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let same = InodeKey::for_location(from) == InodeKey::for_location(to);
    if same && same_name {
        return;
    }
    notify(from, DELETE | if same { RENAME } else { 0 });
    notify(to, CREATE);
    if exchange {
        notify(to, DELETE | if same { RENAME } else { 0 });
        notify(from, CREATE);
    }
}

pub(crate) fn notify(parent: &Location, event: u32) {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let key = InodeKey::for_location(parent);
    let mut pending = Vec::new();
    {
        let mut watches = WATCHES.lock();
        watches.retain(|w| {
            if w.key != key || w.mask & event == 0 {
                return true;
            }
            let (Some(dir), Some(proc)) = (w.dir.upgrade(), w.target.upgrade()) else {
                return false;
            };
            let signo = dir.notify_signo.load(Ordering::Acquire);
            let signal = match Signo::from_repr(signo) {
                Some(signo) => SignalInfo::new_dnotify(signo, w.fd),
                None => SignalInfo::new_kernel(Signo::SIGIO),
            };
            pending.push((proc, signal));
            w.mask & MULTISHOT != 0
        });
        ACTIVE.store(!watches.is_empty(), Ordering::Release);
    }
    for (proc, signal) in pending {
        let _ = send_signal_to_process_data(&proc, Some(signal));
    }
}
