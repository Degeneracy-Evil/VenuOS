use alloc::sync::Arc;
use core::sync::atomic::Ordering;

use super::{
    IPC_CREAT, IPC_EXCL, IPC_INFO, IPC_PRIVATE, IPC_RMID, IPC_SET, IPC_STAT, MSG_INFO, MSG_STAT,
};
use crate::{
    Errno, StarryError, StarryResult,
    ipc::{
        self, IpcPerm,
        msg::{MSGMAX, MSGMNB, Queue, Registry, State, Status},
    },
    mm::{VmMutPtr, VmPtr, vm_load, vm_write_slice},
    sync::Mutex,
    task::UserTaskRef,
};

const MSG_STAT_ANY: i32 = 13;
const IPC_NOWAIT: i32 = 0o4000;
const MSG_NOERROR: i32 = 0o10000;
const MSG_EXCEPT: i32 = 0o20000;
const MSG_COPY: i32 = 0o40000;

pub fn sys_msgget(current: &UserTaskRef, key: i32, flags: i32) -> StarryResult<isize> {
    let cred = current.as_thread().cred();
    let table = Registry::for_task(current);
    let mut guard = table.lock();
    let table = &mut *guard;
    if key != IPC_PRIVATE {
        for queue in table.queues.values() {
            let state = queue.state.lock();
            if state.stat.perm.key != key {
                continue;
            }
            if flags & IPC_CREAT != 0 && flags & IPC_EXCL != 0 {
                return Err(StarryError::AlreadyExists);
            }
            state.stat.perm.check(&cred, flags as u32 & 0o777)?;
            return Ok(queue.id as isize);
        }
        if flags & IPC_CREAT == 0 {
            return Err(StarryError::NotFound);
        }
    }
    let msgmni = current
        .as_thread()
        .proc_data
        .namespace_snapshot()
        .ipc_ns
        .lock_irqsave()
        .msgmni;
    let id = ipc::allocate_id(
        current,
        ipc::MSG_IDS,
        table.queues.len(),
        msgmni,
        &mut table.sequence,
        |idx| table.queues.contains_key(&idx),
    )?;
    let perm = IpcPerm {
        key,
        uid: cred.euid,
        gid: cred.egid,
        cuid: cred.euid,
        cgid: cred.egid,
        mode: flags as u32 & 0o777,
        seq: (id >> 15) as u16,
        pad: 0,
        alignment_pad: 0,
        unused0: 0,
        unused1: 0,
    };
    let stat = Status {
        perm,
        ctime: ipc::now(),
        stime: 0,
        rtime: 0,
        bytes: 0,
        count: 0,
        capacity: MSGMNB as u64,
        sender: 0,
        receiver: 0,
        unused: [0; 2],
    };
    let state = State {
        stat,
        sender: None,
        receiver: None,
        messages: Default::default(),
        removed: false,
    };
    table.queues.insert(
        id & 0x7fff,
        Arc::new(Queue {
            id,
            state: Mutex::new(state),
            changed: 0.into(),
            waiters: crate::task::WaitQueue::new(),
        }),
    );
    Ok(id as isize)
}

// Never lock a sleeping queue mutex in the scheduler's wait predicate.
fn wait(current: &UserTaskRef, queue: &Queue, version: u64) -> StarryResult<()> {
    queue.waiters.wait_if(current, u32::MAX, None, || {
        queue.changed.load(Ordering::Acquire) == version
    })?;
    Ok(())
}

pub fn sys_msgsnd(
    current: &UserTaskRef,
    id: i32,
    ptr: *const i64,
    len: usize,
    flags: i32,
) -> StarryResult<isize> {
    if id < 0 || len > MSGMAX {
        return Err(StarryError::InvalidInput);
    }
    let ty = ptr.vm_read(current)?;
    if ty <= 0 {
        return Err(StarryError::InvalidInput);
    }
    let data = vm_load(current, ptr.wrapping_add(1).cast::<u8>(), len)?;
    let q = Registry::for_task(current).lock().find(id, false)?;
    let thread = current.as_thread();
    let cred = thread.cred();
    let sender = thread.proc_data.identity().snapshot();
    loop {
        let mut s = q.state.lock();
        if s.removed {
            return Err(Errno::EIDRM.into());
        }
        s.stat.perm.check(&cred, 2)?;
        // The count bound also prevents an unlimited number of empty messages.
        if s.stat.bytes + len as u64 <= s.stat.capacity && s.stat.count < s.stat.capacity {
            s.messages
                .try_reserve(1)
                .map_err(|_| StarryError::NoMemory)?;
            s.messages.push_back((ty, data));
            s.stat.count += 1;
            s.stat.bytes += len as u64;
            s.stat.stime = ipc::now();
            s.sender = Some(sender);
            drop(s);
            q.wake();
            return Ok(0);
        }
        if flags & IPC_NOWAIT != 0 {
            return Err(StarryError::WouldBlock);
        }
        let version = q.changed.load(Ordering::Acquire);
        drop(s);
        wait(current, &q, version)?;
    }
}

pub fn sys_msgrcv(
    current: &UserTaskRef,
    id: i32,
    ptr: *mut i64,
    len: usize,
    kind: i64,
    flags: i32,
) -> StarryResult<isize> {
    let copy = flags & MSG_COPY != 0;
    let except = flags & MSG_EXCEPT != 0;
    if id < 0 || len > isize::MAX as usize || (copy && (flags & IPC_NOWAIT == 0 || except)) {
        return Err(StarryError::InvalidInput);
    }
    let q = Registry::for_task(current).lock().find(id, false)?;
    let thread = current.as_thread();
    let cred = thread.cred();
    let receiver = thread.proc_data.identity().snapshot();
    loop {
        let mut s = q.state.lock();
        if s.removed {
            return Err(Errno::EIDRM.into());
        }
        s.stat.perm.check(&cred, 4)?;
        let idx = if copy {
            Some(kind as usize).filter(|&i| i < s.messages.len())
        } else {
            s.select(kind, except)
        };
        if let Some(idx) = idx {
            let (ty, data) = &s.messages[idx];
            let size = len.min(data.len());
            if size < data.len() && flags & MSG_NOERROR == 0 {
                return Err(Errno::E2BIG.into());
            }
            // MSG_COPY is non-destructive, including the last reader and rtime.
            let (ty, data) = if copy {
                (*ty, data[..size].to_vec())
            } else {
                let message = s.messages.remove(idx).unwrap();
                s.stat.bytes -= message.1.len() as u64;
                s.stat.count -= 1;
                s.stat.rtime = ipc::now();
                s.receiver = Some(receiver);
                message
            };
            drop(s);
            if !copy {
                q.wake();
            }
            ptr.vm_write(current, ty)?;
            vm_write_slice(current, ptr.wrapping_add(1).cast::<u8>(), &data[..size])?;
            return Ok(size as isize);
        }
        if flags & IPC_NOWAIT != 0 {
            return Err(Errno::ENOMSG.into());
        }
        let version = q.changed.load(Ordering::Acquire);
        drop(s);
        wait(current, &q, version)?;
    }
}

pub fn sys_msgctl(current: &UserTaskRef, id: i32, cmd: i32, buf: usize) -> StarryResult<isize> {
    let cmd = cmd & !0x100;
    if id < 0 {
        return Err(StarryError::InvalidInput);
    }
    let table = Registry::for_task(current);
    if matches!(cmd, IPC_INFO | MSG_INFO) {
        let table = table.lock();
        let max = table.queues.keys().next_back().copied().unwrap_or_default();
        // Both commands use struct msginfo, never struct msqid_ds.
        let msgmni = current
            .as_thread()
            .proc_data
            .namespace_snapshot()
            .ipc_ns
            .lock_irqsave()
            .msgmni;
        let mut info = [
            (msgmni * MSGMNB / 1024) as i32,
            MSGMNB as i32,
            MSGMAX as i32,
            MSGMNB as i32,
            msgmni as i32,
            16,
            MSGMNB as i32,
            65535,
        ];
        if cmd == MSG_INFO {
            info[0] = table.queues.len() as i32;
            info[1] = 0;
            info[6] = 0;
            for queue in table.queues.values() {
                let stat = queue.state.lock().stat;
                info[1] = info[1].wrapping_add(stat.count as i32);
                info[6] = info[6].wrapping_add(stat.bytes as i32);
            }
        }
        drop(table);
        vm_write_slice(current, buf as *mut i32, &info)?;
        return Ok(max as isize);
    }
    let thread = current.as_thread();
    let cred = thread.cred();
    let by_index = matches!(cmd, MSG_STAT | MSG_STAT_ANY);
    let mut table = table.lock();
    let q = table.find(id, by_index)?;
    if cmd == IPC_RMID {
        let mut s = q.state.lock();
        s.stat.perm.owner(&cred)?;
        s.removed = true;
        table.queues.remove(&(id & 0x7fff));
        drop(s);
        drop(table);
        q.wake();
        return Ok(0);
    }
    drop(table);
    if cmd == IPC_SET {
        let requested = (buf as *const Status).vm_read(current)?;
        let mut s = q.state.lock();
        if s.removed {
            return Err(Errno::EIDRM.into());
        }
        s.stat.perm.owner(&cred)?;
        if requested.capacity > MSGMNB as u64 && !cred.has_cap_sys_resource() {
            return Err(StarryError::OperationNotPermitted);
        }
        if requested.perm.uid == u32::MAX || requested.perm.gid == u32::MAX {
            return Err(StarryError::InvalidInput);
        }
        s.stat.perm.update_from_user(&requested.perm);
        s.stat.capacity = requested.capacity;
        s.stat.ctime = ipc::now();
        drop(s);
        q.wake();
        return Ok(0);
    }
    if !by_index && cmd != IPC_STAT {
        return Err(StarryError::InvalidInput);
    }
    let status = {
        let s = q.state.lock();
        if s.removed {
            return Err(Errno::EIDRM.into());
        }
        if cmd != MSG_STAT_ANY {
            s.stat.perm.check(&cred, 4)?;
        }
        s.status(thread.active_pid_namespace().id())
    };
    (buf as *mut Status).vm_write(current, status)?;
    Ok(if by_index { q.id as isize } else { 0 })
}
