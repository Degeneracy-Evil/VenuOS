//! System V semaphore sets. The namespace owns the identifier table. Each
//! set serializes an entire semop vector, including undo ledger updates.
use alloc::{
    collections::BTreeMap,
    string::String,
    sync::{Arc, Weak},
    vec::Vec,
};
use core::{
    fmt::Write,
    sync::atomic::{AtomicU64, Ordering},
};

use ax_runtime::hal::time::wall_time;
use bytemuck::{AnyBitPattern, NoUninit};
use linux_raw_sys::general::CAP_IPC_OWNER;

use super::IpcPerm;
use crate::{
    Errno, StarryError, StarryResult,
    sync::Mutex,
    task::{Cred, PidSnapshot, Thread, UserTaskRef, WaitQueue},
};

// Bound kernel memory for this guest. Advertise the same limits through
// IPC_INFO and /proc/sys/kernel/sem.
pub(crate) const SEMMSL: usize = 250;
pub(crate) const SEMMNI: usize = 128;
pub(crate) const SEMMNS: usize = SEMMNI * SEMMSL;
pub(crate) const SEMOPM: usize = 500;
pub(crate) const SEMVMX: i32 = 32767;
const SEM_UNDO: i16 = 0x1000;
const IPC_NOWAIT: i16 = 0o4000;

pub(crate) fn now() -> i64 {
    wall_time().as_secs() as i64
}

#[repr(C)]
#[derive(Clone, Copy, AnyBitPattern, NoUninit)]
pub(crate) struct SemStat {
    pub perm: IpcPerm,
    pub otime: i64,
    pub ctime: i64,
    pub count: u64,
    pub unused: [u64; 2],
}

#[repr(C)]
#[derive(Clone, Copy, AnyBitPattern)]
pub struct SemOp {
    pub index: u16,
    pub delta: i16,
    pub flags: i16,
}

#[derive(Default)]
pub(crate) struct Semaphore {
    pub value: i32,
    pub pid: Option<PidSnapshot>,
    pub negative_waiters: usize,
    pub zero_waiters: usize,
    // SETVAL and SETALL cancel outstanding adjustments, even in other tasks.
    reset: u64,
}

impl Semaphore {
    pub fn set(&mut self, value: i32, pid: &PidSnapshot) {
        self.value = value;
        self.pid = Some(pid.clone());
        self.reset = self.reset.wrapping_add(1);
    }

    pub fn waiters(&mut self, zero: bool) -> &mut usize {
        if zero {
            &mut self.zero_waiters
        } else {
            &mut self.negative_waiters
        }
    }
}

pub(crate) struct SetState {
    pub stat: SemStat,
    pub sems: Vec<Semaphore>,
    pub removed: bool,
}

impl SetState {
    pub fn access(&self, cred: &Cred, read: bool, write: bool) -> StarryResult {
        let p = &self.stat.perm;
        let shift = if cred.euid == p.uid || cred.euid == p.cuid {
            6
        } else if cred.in_group(p.gid) || cred.in_group(p.cgid) {
            3
        } else {
            0
        };
        let need = (u32::from(read) << 2) | (u32::from(write) << 1);
        if (p.mode >> shift) & need == need || cred.has_cap(CAP_IPC_OWNER) {
            Ok(())
        } else {
            Err(StarryError::PermissionDenied)
        }
    }

    pub fn owner(&self, cred: &Cred) -> StarryResult {
        let p = &self.stat.perm;
        if cred.euid == p.uid || cred.euid == p.cuid || cred.has_cap_sys_admin() {
            Ok(())
        } else {
            Err(StarryError::OperationNotPermitted)
        }
    }
}

pub(crate) struct Set {
    pub id: i32,
    pub state: Mutex<SetState>,
    pub changed: AtomicU64,
    pub queue: WaitQueue,
}

impl Set {
    pub fn wake(&self) {
        self.changed.fetch_add(1, Ordering::Release);
        self.queue.wake(usize::MAX, u32::MAX);
    }
}

#[derive(Default)]
pub(crate) struct Registry {
    pub sets: BTreeMap<i32, Arc<Set>>,
    sequence: u16,
}

impl Registry {
    pub fn for_task(task: &UserTaskRef) -> Arc<Mutex<Self>> {
        task.as_thread()
            .proc_data
            .namespace_snapshot()
            .ipc_ns
            .lock_irqsave()
            .semaphores
            .clone()
    }

    pub fn find(&self, id: i32, by_index: bool) -> StarryResult<Arc<Set>> {
        let index = id & 0x7fff;
        self.sets
            .get(&index)
            .filter(|set| by_index || set.id == id)
            .cloned()
            .ok_or(StarryError::InvalidInput)
    }

    pub fn create(&mut self, key: i32, mode: u32, count: usize, cred: &Cred) -> StarryResult<i32> {
        let index = (0..SEMMNI as i32)
            .find(|idx| !self.sets.contains_key(idx))
            .ok_or(Errno::ENOSPC)?;
        let seq = self.sequence;
        self.sequence = self.sequence.wrapping_add(1);
        let id = (i32::from(seq) << 15) | index;
        let stat = SemStat {
            perm: IpcPerm {
                key,
                uid: cred.euid,
                gid: cred.egid,
                cuid: cred.euid,
                cgid: cred.egid,
                mode: mode & 0o777,
                seq,
                pad: 0,
                alignment_pad: 0,
                unused0: 0,
                unused1: 0,
            },
            count: count as u64,
            ctime: now(),
            otime: 0,
            unused: [0; 2],
        };
        let mut sems = Vec::new();
        sems.try_reserve_exact(count)
            .map_err(|_| StarryError::NoMemory)?;
        sems.resize_with(count, Semaphore::default);
        self.sets.insert(
            index,
            Arc::new(Set {
                id,
                state: Mutex::new(SetState {
                    stat,
                    sems,
                    removed: false,
                }),
                changed: AtomicU64::new(0),
                queue: WaitQueue::new(),
            }),
        );
        Ok(id)
    }

    pub fn render(&self) -> String {
        let mut out = String::from(
            "       key      semid perms      nsems   uid   gid  cuid  cgid      otime      \
             ctime\n",
        );
        for set in self.sets.values() {
            let stat = set.state.lock().stat;
            let p = stat.perm;
            let _ = writeln!(
                out,
                "{:10} {:10} {:5o} {:10} {:5} {:5} {:5} {:5} {:10} {:10}",
                p.key,
                set.id,
                p.mode,
                stat.count,
                p.uid,
                p.gid,
                p.cuid,
                p.cgid,
                stat.otime,
                stat.ctime
            );
        }
        out
    }
}

struct Adjustment {
    set: Weak<Set>,
    reset: u64,
    delta: i32,
}

#[derive(Default)]
struct Ledger {
    // A task may have used more than one IPC namespace during its lifetime.
    entries: BTreeMap<(usize, usize), Adjustment>,
    exiting: Option<PidSnapshot>,
}

pub(crate) struct UndoList(Mutex<Ledger>);

scope_local::scope_local! {
    pub static SEM_UNDO_LIST: Option<Arc<UndoList>> = None;
}

pub(crate) fn undo_list(thread: &Thread) -> Arc<UndoList> {
    if let Some(list) = thread.clone_scope_item(&SEM_UNDO_LIST) {
        return list;
    }
    let list = Arc::new(UndoList(Mutex::new(Ledger::default())));
    thread.with_current_scope_mut(|scope| *SEM_UNDO_LIST.scope_mut(scope) = Some(list.clone()));
    list
}

pub(crate) fn release_undo(thread: &Thread) {
    if let Some(list) = thread.with_current_scope_mut(|scope| SEM_UNDO_LIST.scope_mut(scope).take())
    {
        let pid = thread.proc_data.identity().snapshot();
        list.0.lock().exiting = Some(pid);
    }
}

impl Drop for UndoList {
    fn drop(&mut self) {
        // Only the last CLONE_SYSVSEM owner applies adjustments. Drain the
        // ledger before taking any set lock so lock order cannot invert.
        let Ledger { entries, exiting } = core::mem::take(&mut *self.0.lock());
        let Some(pid) = exiting else { return };
        let mut entries = entries.into_iter().peekable();
        while let Some(((key, _), entry)) = entries.peek() {
            let key = *key;
            let Some(set) = entry.set.upgrade() else {
                entries.next();
                continue;
            };
            let mut state = set.state.lock();
            let mut changed = false;
            while entries.peek().is_some_and(|((k, _), _)| *k == key) {
                let ((_, index), adjustment) = entries.next().unwrap();
                if state.removed {
                    continue;
                }
                let sem = &mut state.sems[index];
                if sem.reset != adjustment.reset {
                    continue;
                }
                sem.value = (sem.value + adjustment.delta).clamp(0, SEMVMX);
                sem.pid = Some(pid.clone());
                changed = true;
            }
            if changed {
                state.stat.otime = now();
                drop(state);
                set.wake();
            }
        }
    }
}

/// Stage repeated operations against the preceding staged value. No shared
/// state changes until the entire vector can complete without sleeping.
pub(crate) fn attempt(
    set: &Arc<Set>,
    state: &mut SetState,
    ops: &[SemOp],
    list: Option<&UndoList>,
    pid: &PidSnapshot,
) -> StarryResult<Option<(usize, bool)>> {
    let mut ledger = list.map(|list| list.0.lock());
    let key = Arc::as_ptr(set) as usize;
    let mut staged = BTreeMap::new();
    for op in ops {
        let index = op.index as usize;
        let sem = &state.sems[index];
        let (value, adjustment) = staged.entry(index).or_insert((sem.value, None));
        let next = *value + i32::from(op.delta);
        if next < 0 || (op.delta == 0 && *value != 0) {
            if op.flags & IPC_NOWAIT != 0 {
                return Err(StarryError::WouldBlock);
            }
            return Ok(Some((index, op.delta == 0)));
        }
        if next > SEMVMX {
            return Err(StarryError::OutOfRange);
        }
        if op.flags & SEM_UNDO != 0 && op.delta != 0 {
            let old = adjustment.unwrap_or_else(|| {
                ledger
                    .as_ref()
                    .and_then(|l| l.entries.get(&(key, index)))
                    .filter(|a| a.reset == sem.reset)
                    .map_or(0, |a| a.delta)
            });
            let undo = old - i32::from(op.delta);
            if !(-32768..=SEMVMX).contains(&undo) {
                return Err(StarryError::OutOfRange);
            }
            *adjustment = Some(undo);
        }
        *value = next;
    }
    if let Some(l) = &mut ledger {
        l.entries.retain(|_, a| a.set.strong_count() != 0);
    }
    for (index, (value, adjustment)) in staged {
        let sem = &mut state.sems[index];
        sem.value = value;
        sem.pid = Some(pid.clone());
        if let (Some(l), Some(delta)) = (&mut ledger, adjustment) {
            if delta == 0 {
                l.entries.remove(&(key, index));
            } else {
                l.entries.insert(
                    (key, index),
                    Adjustment {
                        set: Arc::downgrade(set),
                        reset: sem.reset,
                        delta,
                    },
                );
            }
        }
    }
    state.stat.otime = now();
    Ok(None)
}

pub(crate) fn wants_undo(ops: &[SemOp]) -> bool {
    ops.iter()
        .any(|op| op.flags & SEM_UNDO != 0 && op.delta != 0)
}
