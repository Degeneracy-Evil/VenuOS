use alloc::{
    borrow::Cow,
    collections::{BTreeMap, VecDeque},
    string::String,
    sync::{Arc, Weak},
    vec::Vec,
};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use ax_lazyinit::LazyLock;
use axfs_ng_vfs::Location;
use axpoll::{IoEvents, Pollable};
use axpoll_set::PollSet;
use linux_raw_sys::{
    general::{
        IN_ALL_EVENTS, IN_ATTRIB, IN_CREATE, IN_DELETE, IN_DELETE_SELF, IN_DONT_FOLLOW,
        IN_EXCL_UNLINK, IN_IGNORED, IN_ISDIR, IN_MASK_ADD, IN_MASK_CREATE, IN_MOVE_SELF,
        IN_MOVED_FROM, IN_MOVED_TO, IN_ONESHOT, IN_ONLYDIR, IN_Q_OVERFLOW,
    },
    ioctl::FIONREAD,
};

use super::InodeKey;
use crate::{
    StarryError, StarryResult,
    file::{FileLike, IoDst, IoSrc},
    mm::VmMutPtr,
    sync::Mutex,
    task::{
        current_user_task,
        future::{block_on_user, poll_io},
    },
};

const INOTIFY_EVENT_SIZE: usize = 16;
pub(crate) static MAX_QUEUED_EVENTS: AtomicUsize = AtomicUsize::new(16384);
pub(crate) static MAX_USER_INSTANCES: AtomicUsize = AtomicUsize::new(128);
pub(crate) static MAX_USER_WATCHES: AtomicUsize = AtomicUsize::new(8192);
static COOKIE: AtomicU32 = AtomicU32::new(1);
static USERS: Mutex<BTreeMap<u32, (usize, usize)>> = Mutex::new(BTreeMap::new());
static EXCLUSIONS: AtomicUsize = AtomicUsize::new(0);
static LIVE: AtomicUsize = AtomicUsize::new(0);
static INOTIFY_INSTANCES: LazyLock<Mutex<Vec<Weak<Inotify>>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

struct Watch {
    key: InodeKey,
    dev: u64,
    mask: u32,
}
#[derive(Default)]
struct InotifyState {
    next_wd: i32,
    watches: BTreeMap<i32, Watch>,
    queue: VecDeque<Vec<u8>>,
    overflow: bool,
}
pub struct Inotify {
    uid: u32,
    max_events: usize,
    check_unlink: AtomicBool,
    non_blocking: AtomicBool,
    state: Mutex<InotifyState>,
    poll_rx: PollSet,
}

impl Drop for Inotify {
    fn drop(&mut self) {
        if self.check_unlink.load(Ordering::Relaxed) {
            EXCLUSIONS.fetch_sub(1, Ordering::Release);
        }
        LIVE.fetch_sub(1, Ordering::Release);
        let count = self.state.lock().watches.len();
        let mut users = USERS.lock();
        if let Some((instances, watches)) = users.get_mut(&self.uid) {
            *watches -= count;
            *instances -= 1;
            if *instances == 0 {
                users.remove(&self.uid);
            }
        }
    }
}

impl Inotify {
    pub fn new() -> StarryResult<Arc<Self>> {
        let uid = current_user_task().as_thread().cred().uid;
        {
            let mut users = USERS.lock();
            let counts = users.entry(uid).or_default();
            if counts.0 >= MAX_USER_INSTANCES.load(Ordering::Relaxed) {
                return Err(StarryError::TooManyOpenFiles);
            }
            counts.0 += 1;
        }
        let obj = Arc::new(Self {
            uid,
            check_unlink: AtomicBool::new(false),
            max_events: MAX_QUEUED_EVENTS.load(Ordering::Relaxed),
            non_blocking: AtomicBool::new(false),
            state: Mutex::new(InotifyState {
                next_wd: 1,
                ..Default::default()
            }),
            poll_rx: PollSet::new(),
        });
        let mut registry = INOTIFY_INSTANCES.lock();
        registry.retain(|w| w.strong_count() != 0);
        registry.push(Arc::downgrade(&obj));
        LIVE.fetch_add(1, Ordering::Release);
        Ok(obj)
    }

    pub fn add_watch(&self, loc: &Location, mask: u32) -> StarryResult<i32> {
        let valid = IN_ALL_EVENTS
            | IN_ONLYDIR
            | IN_DONT_FOLLOW
            | IN_MASK_CREATE
            | IN_MASK_ADD
            | IN_ONESHOT
            | IN_EXCL_UNLINK;
        if mask & IN_ALL_EVENTS == 0
            || mask & !valid != 0
            || (mask & IN_MASK_ADD != 0 && mask & IN_MASK_CREATE != 0)
        {
            return Err(StarryError::InvalidInput);
        }
        if mask & IN_ONLYDIR != 0 && !loc.is_dir() {
            return Err(StarryError::NotADirectory);
        }
        if mask & IN_EXCL_UNLINK != 0 && !self.check_unlink.swap(true, Ordering::AcqRel) {
            EXCLUSIONS.fetch_add(1, Ordering::Release);
        }
        let key = InodeKey::for_location(loc);
        let bits = mask & (IN_ALL_EVENTS | IN_ONESHOT | IN_EXCL_UNLINK);
        let mut state = self.state.lock();
        if let Some((wd, watch)) = state.watches.iter_mut().find(|(_, w)| w.key == key) {
            if mask & IN_MASK_CREATE != 0 {
                return Err(StarryError::AlreadyExists);
            }
            watch.mask = if mask & IN_MASK_ADD != 0 {
                watch.mask | bits
            } else {
                bits
            };
            return Ok(*wd);
        }
        let wd = state.next_wd;
        let next = wd.checked_add(1).ok_or(StarryError::NoMemory)?;
        {
            let mut users = USERS.lock();
            let counts = users.get_mut(&self.uid).unwrap();
            if counts.1 >= MAX_USER_WATCHES.load(Ordering::Relaxed) {
                return Err(StarryError::StorageFull);
            }
            counts.1 += 1;
        }
        state.next_wd = next;
        state.watches.insert(
            wd,
            Watch {
                key,
                dev: loc.mountpoint().device() as u64,
                mask: bits,
            },
        );
        Ok(wd)
    }

    pub(crate) fn fdinfo(&self, info: &mut String) {
        use core::fmt::Write;
        for (wd, w) in &self.state.lock().watches {
            let _ = writeln!(
                info,
                "inotify wd:{wd:x} ino:{:x} sdev:{:x} mask:{:x} ignored_mask:0",
                w.key.inode, w.dev, w.mask
            );
        }
    }
    fn remove(&self, state: &mut InotifyState, wd: i32) -> StarryResult {
        state.watches.remove(&wd).ok_or(StarryError::InvalidInput)?;
        USERS.lock().get_mut(&self.uid).unwrap().1 -= 1;
        self.enqueue(state, wd, IN_IGNORED, 0, None);
        Ok(())
    }
    pub fn rm_watch(&self, wd: i32) -> StarryResult {
        self.remove(&mut self.state.lock(), wd)?;
        unsafe { self.poll_rx.wake(IoEvents::IN) };
        Ok(())
    }
    fn event(&self, key: InodeKey, mask: u32, cookie: u32, name: Option<&str>, unlinked: bool) {
        let mut state = self.state.lock();
        let Some((&wd, w)) = state.watches.iter().find(|(_, w)| w.key == key) else {
            return;
        };
        let bits = w.mask;
        let matched = mask & bits & IN_ALL_EVENTS != 0
            && !(unlinked && bits & IN_EXCL_UNLINK != 0 && name.is_some());
        if matched {
            self.enqueue(&mut state, wd, mask, cookie, name);
        }
        let retire = mask & IN_DELETE_SELF != 0 || (matched && bits & IN_ONESHOT != 0);
        if retire {
            let _ = self.remove(&mut state, wd);
        }
        drop(state);
        if matched || retire {
            unsafe { self.poll_rx.wake(IoEvents::IN) };
        }
    }
    fn enqueue(
        &self,
        state: &mut InotifyState,
        wd: i32,
        mask: u32,
        cookie: u32,
        name: Option<&str>,
    ) {
        let (wd, mask, cookie, name) = if state.queue.len() >= self.max_events {
            if state.overflow {
                return;
            }
            state.overflow = true;
            (-1, IN_Q_OVERFLOW, 0, None)
        } else {
            (wd, mask, cookie, name)
        };
        let len = name.map_or(0, |n| (n.len() + 1).next_multiple_of(INOTIFY_EVENT_SIZE));
        let mut event = Vec::with_capacity(INOTIFY_EVENT_SIZE + len);
        event.extend_from_slice(&wd.to_ne_bytes());
        event.extend_from_slice(&mask.to_ne_bytes());
        event.extend_from_slice(&cookie.to_ne_bytes());
        event.extend_from_slice(&(len as u32).to_ne_bytes());
        if let Some(name) = name {
            event.extend_from_slice(name.as_bytes());
            event.resize(INOTIFY_EVENT_SIZE + len, 0);
        }
        if mask != IN_IGNORED && state.queue.back() == Some(&event) {
            return;
        }
        state.queue.push_back(event);
    }
}

impl FileLike for Inotify {
    fn validate_write_access(&self) -> StarryResult {
        Err(StarryError::BadFileDescriptor)
    }

    fn read(&self, dst: &mut IoDst) -> StarryResult<usize> {
        if dst.remaining_mut() < INOTIFY_EVENT_SIZE {
            return Err(StarryError::InvalidInput);
        }

        let task = current_user_task();
        block_on_user(
            &task,
            poll_io(self, IoEvents::IN, self.nonblocking(), || {
                let mut state = self.state.lock();
                let mut written = 0;
                while let Some(event) = state.queue.front() {
                    if dst.remaining_mut() < event.len() {
                        if written == 0 {
                            return Err(StarryError::InvalidInput);
                        }
                        break;
                    }
                    let overflow = event[..4] == (-1i32).to_ne_bytes();
                    written += dst.write(event)?;
                    if overflow {
                        state.overflow = false;
                    }
                    state.queue.pop_front();
                }
                if written == 0 {
                    Err(crate::StarryError::WouldBlock)
                } else {
                    Ok(written)
                }
            }),
        )
        .into_result()?
    }

    fn write(&self, _src: &mut IoSrc) -> StarryResult<usize> {
        Err(StarryError::BadFileDescriptor)
    }

    fn nonblocking(&self) -> bool {
        self.non_blocking.load(Ordering::Acquire)
    }

    fn set_nonblocking(&self, non_blocking: bool) -> StarryResult {
        self.non_blocking.store(non_blocking, Ordering::Release);
        Ok(())
    }

    fn path(&self) -> Cow<'_, str> {
        "anon_inode:[inotify]".into()
    }

    fn ioctl(
        &self,
        current: &crate::task::UserTaskRef,
        cmd: u32,
        arg: usize,
    ) -> crate::StarryResult<usize> {
        match cmd {
            FIONREAD => {
                let pending = self
                    .state
                    .lock()
                    .queue
                    .iter()
                    .map(Vec::len)
                    .sum::<usize>()
                    .min(u32::MAX as usize) as u32;
                (arg as *mut u32).vm_write(current, pending)?;
                Ok(0)
            }
            _ => Err(StarryError::NotATty),
        }
    }
}

impl Pollable for Inotify {
    fn poll(&self) -> IoEvents {
        let mut events = IoEvents::empty();
        events.set(IoEvents::IN, !self.state.lock().queue.is_empty());
        events
    }

    unsafe fn register_shared(
        &self,
        sink: &mut dyn axpoll::SharedRegistrationSink,
        events: IoEvents,
    ) {
        if events.contains(IoEvents::IN) {
            unsafe { sink.register_shared(&self.poll_rx, IoEvents::IN) };
        }
    }

    unsafe fn register_exclusive(
        &self,
        sink: &mut dyn axpoll::ExclusiveRegistrationSink,
        events: IoEvents,
    ) {
        if events.contains(IoEvents::IN) {
            unsafe { sink.register_exclusive(&self.poll_rx, IoEvents::IN) };
        }
    }
}

fn snapshot_live_instances<T>(instances: &mut Vec<Weak<T>>) -> Vec<Arc<T>> {
    let mut live = Vec::with_capacity(instances.len());
    instances.retain(|instance| {
        if let Some(instance) = instance.upgrade() {
            live.push(instance);
            true
        } else {
            false
        }
    });
    live
}

pub(crate) fn active() -> bool {
    LIVE.load(Ordering::Acquire) > 0
}

fn dispatch(loc: &Location, mask: u32, cookie: u32, name: Option<&str>, unlinked: bool) {
    if !active() {
        return;
    }
    let key = InodeKey::for_location(loc);
    let instances = snapshot_live_instances(&mut INOTIFY_INSTANCES.lock());
    for i in instances {
        i.event(key, mask, cookie, name, unlinked);
    }
}

/// A watch belongs to an inode, so removing a single bind mount must
/// not retire it while the same filesystem still has active mounts.
pub(crate) fn unmounted(filesystem: axfs_ng_vfs::FilesystemId) {
    if !active() {
        return;
    }
    let live = snapshot_live_instances(&mut INOTIFY_INSTANCES.lock());
    for instance in live {
        let mut state = instance.state.lock();
        let retired: Vec<_> = state
            .watches
            .iter()
            .filter_map(|(&wd, watch)| (watch.key.filesystem == filesystem).then_some(wd))
            .collect();
        if retired.is_empty() {
            continue;
        }
        for wd in retired {
            instance.enqueue(&mut state, wd, linux_raw_sys::general::IN_UNMOUNT, 0, None);
            let _ = instance.remove(&mut state, wd);
        }
        drop(state);
        unsafe { instance.poll_rx.wake(IoEvents::IN) };
    }
}

pub(crate) fn change(loc: &Location, mask: u32) {
    if !active() {
        return;
    }
    let mask = if loc.is_dir() { mask | IN_ISDIR } else { mask };
    if let Some(parent) = loc.parent() {
        let unlinked = mask & IN_CREATE == 0
            && EXCLUSIONS.load(Ordering::Acquire) > 0
            && loc.metadata().is_ok_and(|m| m.nlink == 0);
        dispatch(&parent, mask, 0, Some(&loc.name()), unlinked);
    }
    if mask & IN_CREATE == 0 {
        dispatch(loc, mask, 0, None, false);
    }
}

pub(crate) fn deleted(parent: Option<&Location>, loc: &Location, name: &str, last: bool) {
    if !active() {
        return;
    }
    if !loc.is_dir() {
        dispatch(loc, IN_ATTRIB, 0, None, false);
    }
    if let Some(p) = parent {
        dispatch(
            p,
            IN_DELETE | if loc.is_dir() { IN_ISDIR } else { 0 },
            0,
            Some(name),
            false,
        );
    }
    if last {
        dispatch(loc, IN_DELETE_SELF, 0, None, false);
    }
}

pub(crate) fn moved(from: &Location, old: &str, to: &Location, new: &str, loc: &Location) {
    if !active() || (InodeKey::for_location(from) == InodeKey::for_location(to) && old == new) {
        return;
    }
    let mut cookie = COOKIE.fetch_add(1, Ordering::Relaxed);
    if cookie == 0 {
        cookie = COOKIE.fetch_add(1, Ordering::Relaxed);
    }
    let flag = if loc.is_dir() { IN_ISDIR } else { 0 };
    dispatch(from, IN_MOVED_FROM | flag, cookie, Some(old), false);
    dispatch(to, IN_MOVED_TO | flag, cookie, Some(new), false);
    dispatch(loc, IN_MOVE_SELF, 0, None, false);
}

#[cfg(all(test, not(axtest)))]
mod tests {
    use alloc::vec;

    use super::*;

    #[test]
    fn live_instance_snapshot_is_owned_and_prunes_stale_entries() {
        let live = Arc::new(7_u8);
        let stale = Arc::new(9_u8);
        let mut instances = vec![Arc::downgrade(&live), Arc::downgrade(&stale)];
        drop(stale);

        let snapshot = snapshot_live_instances(&mut instances);
        instances.push(Arc::downgrade(&live));

        assert_eq!(snapshot.len(), 1);
        assert_eq!(*snapshot[0], 7);
        assert_eq!(instances.len(), 2);
    }
}
