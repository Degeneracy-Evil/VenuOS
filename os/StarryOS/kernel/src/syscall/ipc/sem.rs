use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use ax_runtime::hal::time::monotonic_time;
use linux_raw_sys::general::timespec;

use super::{IPC_CREAT, IPC_EXCL, IPC_INFO, IPC_PRIVATE, IPC_RMID, IPC_SET, IPC_STAT};
use crate::{
    Errno, StarryError, StarryResult,
    ipc::sem::{self, Registry, SEMMNI, SEMMNS, SEMMSL, SEMOPM, SEMVMX, SemOp, SemStat},
    mm::{VmMutPtr, VmPtr, vm_load, vm_write_slice},
    task::UserTaskRef,
    time::TimeValueLike,
};

const GETPID: i32 = 11;
const GETVAL: i32 = 12;
const GETALL: i32 = 13;
const GETNCNT: i32 = 14;
const GETZCNT: i32 = 15;
const SETVAL: i32 = 16;
const SETALL: i32 = 17;
const SEM_STAT: i32 = 18;
const SEM_INFO: i32 = 19;
const SEM_STAT_ANY: i32 = 20;

pub fn sys_semget(
    current: &UserTaskRef,
    key: i32,
    count: usize,
    flags: i32,
) -> StarryResult<isize> {
    if count > SEMMSL {
        return Err(StarryError::InvalidInput);
    }
    let table = Registry::for_task(current);
    let cred = current.as_thread().cred();
    let mut table = table.lock();
    if key != IPC_PRIVATE {
        for set in table.sets.values() {
            let state = set.state.lock();
            if state.stat.perm.key != key {
                continue;
            }
            if flags & IPC_CREAT != 0 && flags & IPC_EXCL != 0 {
                return Err(Errno::EEXIST.into());
            }
            if count > state.sems.len() {
                return Err(StarryError::InvalidInput);
            }
            state.access(&cred, flags & 0o444 != 0, flags & 0o222 != 0)?;
            return Ok(set.id as isize);
        }
        if flags & IPC_CREAT == 0 {
            return Err(StarryError::NotFound);
        }
    }
    if count == 0 {
        return Err(StarryError::InvalidInput);
    }
    Ok(table.create(current, key, flags as u32, count, &cred)? as isize)
}

pub fn sys_semctl(
    current: &UserTaskRef,
    id: i32,
    num: usize,
    cmd: i32,
    arg: usize,
) -> StarryResult<isize> {
    let cmd = cmd & !0x100; // IPC_64
    if id < 0 {
        return Err(StarryError::InvalidInput);
    }
    let table = Registry::for_task(current);
    let thread = current.as_thread();
    let cred = thread.cred();
    if matches!(cmd, IPC_INFO | SEM_INFO) {
        let table = table.lock();
        let max = table.sets.keys().next_back().copied().unwrap_or_default();
        let (sets, total) = if cmd == SEM_INFO {
            (
                table.sets.len(),
                table
                    .sets
                    .values()
                    .map(|s| s.state.lock().sems.len())
                    .sum::<usize>(),
            )
        } else {
            (20, SEMVMX as usize)
        };
        drop(table);
        let info = [
            SEMMNS,
            SEMMNI,
            SEMMNS,
            SEMMNS,
            SEMMSL,
            SEMOPM,
            SEMOPM,
            sets,
            SEMVMX as usize,
            total,
        ];
        vm_write_slice(current, arg as *mut i32, &info.map(|v| v as i32))?;
        return Ok(max as isize);
    }
    let by_index = matches!(cmd, SEM_STAT | SEM_STAT_ANY);
    let set = table.lock().find(id, by_index)?;
    if cmd == IPC_RMID {
        let mut table = table.lock();
        let mut state = set.state.lock();
        if state.removed {
            return Err(Errno::EIDRM.into());
        }
        state.owner(&cred)?;
        state.removed = true;
        table.sets.remove(&(id & 0x7fff));
        drop(state);
        drop(table);
        set.wake();
        return Ok(0);
    }

    // No faultable memory access while holding IPC object locks.
    let updated = if cmd == IPC_SET {
        Some((arg as *const SemStat).vm_read(current)?)
    } else {
        None
    };
    let all = if cmd == SETALL {
        let len = set.state.lock().sems.len();
        Some(vm_load(current, arg as *const u16, len)?)
    } else {
        None
    };
    let mut state = set.state.lock();
    if state.removed {
        return Err(Errno::EIDRM.into());
    }
    match cmd {
        IPC_SET => {
            state.owner(&cred)?;
            let perm = &updated.unwrap().perm;
            if perm.uid == u32::MAX || perm.gid == u32::MAX {
                return Err(StarryError::InvalidInput);
            }
            state.stat.perm.update_from_user(perm);
        }
        IPC_STAT | SEM_STAT | SEM_STAT_ANY => {
            if cmd != SEM_STAT_ANY {
                state.access(&cred, true, false)?;
            }
            let stat = state.stat;
            drop(state);
            (arg as *mut SemStat).vm_write(current, stat)?;
            return Ok(if by_index { set.id as isize } else { 0 });
        }
        GETALL => {
            state.access(&cred, true, false)?;
            let data: Vec<_> = state.sems.iter().map(|sem| sem.value as u16).collect();
            drop(state);
            vm_write_slice(current, arg as *mut u16, &data)?;
            return Ok(0);
        }
        SETALL => {
            state.access(&cred, false, true)?;
            let all = all.unwrap();
            if all.iter().any(|&n| i32::from(n) > SEMVMX) {
                return Err(StarryError::OutOfRange);
            }
            let pid = thread.proc_data.identity().snapshot();
            for (sem, n) in state.sems.iter_mut().zip(all) {
                sem.set(i32::from(n), &pid);
            }
        }
        SETVAL | GETVAL | GETPID | GETNCNT | GETZCNT => {
            if num >= state.sems.len() {
                return Err(StarryError::InvalidInput);
            }
            state.access(&cred, cmd != SETVAL, cmd == SETVAL)?;
            let sem = &mut state.sems[num];
            match cmd {
                GETVAL => return Ok(sem.value as isize),
                GETNCNT => return Ok(sem.negative_waiters as isize),
                GETZCNT => return Ok(sem.zero_waiters as isize),
                GETPID => {
                    return Ok(sem
                        .pid
                        .as_ref()
                        .and_then(|p| p.visible_number(thread.active_pid_namespace().id()))
                        .map_or(0, |n| n.get() as isize));
                }
                _ => {
                    let value = arg as i32;
                    if !(0..=SEMVMX).contains(&value) {
                        return Err(StarryError::OutOfRange);
                    }
                    sem.set(value, &thread.proc_data.identity().snapshot());
                }
            }
        }
        _ => return Err(StarryError::InvalidInput),
    }
    state.stat.ctime = crate::ipc::now();
    drop(state);
    set.wake();
    Ok(0)
}

pub fn sys_semtimedop(
    current: &UserTaskRef,
    id: i32,
    user_ops: *const SemOp,
    count: usize,
    timeout: *const timespec,
) -> StarryResult<isize> {
    if id < 0 || count == 0 {
        return Err(StarryError::InvalidInput);
    }
    if count > SEMOPM {
        return Err(StarryError::ArgumentListTooLong);
    }
    let ops = vm_load(current, user_ops, count)?;
    let deadline = if timeout.is_null() {
        None
    } else {
        // SAFETY: the ABI timespec consists only of integers.
        let ts = unsafe { timeout.vm_read_uninit(current)?.assume_init() };
        Some(monotonic_time().saturating_add(ts.try_into_time_value()?))
    };
    let set = Registry::for_task(current).lock().find(id, false)?;
    let thread = current.as_thread();
    let pid = thread.proc_data.identity().snapshot();
    let cred = thread.cred();
    let alter = ops.iter().any(|op| op.delta != 0);
    let list = sem::wants_undo(&ops).then(|| sem::undo_list(thread));
    let mut state = set.state.lock();
    if ops.iter().any(|op| op.index as usize >= state.sems.len()) {
        return Err(Errno::EFBIG.into());
    }
    loop {
        if state.removed {
            return Err(Errno::EIDRM.into());
        }
        state.access(&cred, !alter, alter)?;
        let Some((index, zero)) = sem::attempt(&set, &mut state, &ops, list.as_deref(), &pid)?
        else {
            drop(state);
            if alter {
                set.wake();
            }
            return Ok(0);
        };
        let remaining = deadline.map(|t| t.saturating_sub(monotonic_time()));
        if remaining.is_some_and(|t| t.is_zero()) {
            return Err(StarryError::WouldBlock);
        }
        *state.sems[index].waiters(zero) += 1;
        // The generation closes the unlock/enqueue race. The queue condition
        // is a single atomic read and never takes the sleeping set mutex.
        let version = set.changed.load(Ordering::Acquire);
        drop(state);
        let waited = set.queue.wait_if(current, u32::MAX, remaining, || {
            set.changed.load(Ordering::Acquire) == version
        });
        state = set.state.lock();
        *state.sems[index].waiters(zero) -= 1;
        if state.removed {
            return Err(Errno::EIDRM.into());
        }
        if let Err(error) = waited {
            if error.linux_errno() == Errno::ETIMEDOUT {
                return Err(StarryError::WouldBlock);
            }
            return Err(error);
        }
    }
}
