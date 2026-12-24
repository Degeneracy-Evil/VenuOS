//! A namespace owns its queues. Holding an Arc across a sleep lets IPC_RMID
//! wake old waiters without confusing them with a newly allocated queue.
use alloc::{
    collections::{BTreeMap, VecDeque},
    string::String,
    sync::Arc,
    vec::Vec,
};
use core::{
    fmt::Write,
    sync::atomic::{AtomicU64, Ordering},
};

use super::IpcPerm;
use crate::{
    StarryError, StarryResult,
    sync::Mutex,
    task::{PidNamespaceId, PidSnapshot, UserTaskRef, WaitQueue},
};

pub(crate) const MSGMNI: usize = 256;
pub(crate) const MSGMNB: usize = 16384;
pub(crate) const MSGMAX: usize = 8192;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::AnyBitPattern, bytemuck::NoUninit)]
pub struct Status {
    pub perm: IpcPerm,
    pub stime: i64,
    pub rtime: i64,
    pub ctime: i64,
    pub bytes: u64,
    pub count: u64,
    pub capacity: u64,
    pub sender: i32,
    pub receiver: i32,
    pub unused: [u64; 2],
}

pub(crate) struct State {
    pub stat: Status,
    pub sender: Option<PidSnapshot>,
    pub receiver: Option<PidSnapshot>,
    pub messages: VecDeque<(i64, Vec<u8>)>,
    pub removed: bool,
}

impl State {
    pub fn status(&self, observer: PidNamespaceId) -> Status {
        let pid = |p: &Option<PidSnapshot>| {
            p.as_ref()
                .and_then(|s| s.visible_number(observer))
                .map_or(0, |n| n.get() as i32)
        };
        Status {
            sender: pid(&self.sender),
            receiver: pid(&self.receiver),
            ..self.stat
        }
    }

    pub fn select(&self, kind: i64, except: bool) -> Option<usize> {
        if kind < 0 {
            return self
                .messages
                .iter()
                .enumerate()
                .filter(|(_, (ty, _))| *ty <= kind.saturating_abs())
                .min_by_key(|(_, (ty, _))| *ty)
                .map(|(idx, _)| idx);
        }
        self.messages
            .iter()
            .position(|(ty, _)| kind == 0 || (*ty == kind) != except)
    }
}

pub(crate) struct Queue {
    pub id: i32,
    pub state: Mutex<State>,
    pub changed: AtomicU64,
    pub waiters: WaitQueue,
}

impl Queue {
    pub fn wake(&self) {
        self.changed.fetch_add(1, Ordering::Release);
        self.waiters.wake(usize::MAX, u32::MAX);
    }
}

#[derive(Default)]
pub(crate) struct Registry {
    pub queues: BTreeMap<i32, Arc<Queue>>,
    pub sequence: u16,
}

impl Registry {
    pub fn for_task(current: &UserTaskRef) -> Arc<Mutex<Self>> {
        current
            .as_thread()
            .proc_data
            .namespace_snapshot()
            .ipc_ns
            .lock_irqsave()
            .messages
            .clone()
    }
    pub fn find(&self, id: i32, by_index: bool) -> StarryResult<Arc<Queue>> {
        self.queues
            .get(&(id & 0x7fff))
            .filter(|q| id >= 0 && (by_index || q.id == id))
            .cloned()
            .ok_or(StarryError::InvalidInput)
    }
    pub fn render(&self, observer: PidNamespaceId) -> String {
        let mut s = String::from(
            "       key      msqid perms      cbytes       qnum lspid lrpid   uid   gid  cuid  \
             cgid      stime      rtime      ctime\n",
        );
        for q in self.queues.values() {
            let stat = q.state.lock().status(observer);
            let p = stat.perm;
            let _ = writeln!(
                s,
                "{:10} {:10} {:5o} {:11} {:10} {:5} {:5} {:5} {:5} {:5} {:5} {:10} {:10} {:10}",
                p.key,
                q.id,
                p.mode,
                stat.bytes,
                stat.count,
                stat.sender,
                stat.receiver,
                p.uid,
                p.gid,
                p.cuid,
                p.cgid,
                stat.stime,
                stat.rtime,
                stat.ctime
            );
        }
        s
    }
}
