//! In-kernel IPC objects that are not tied to a single syscall module.
//!
//! POSIX message queues (`mq_*`) live here because the queue object is a
//! [`FileLike`](crate::file::FileLike) fd target shared by the syscall layer
//! (`syscall::ipc`) and the `/dev/mqueue` pseudo filesystem
//! (`pseudofs::mqueue`). Keeping the object, its namespace registry and its
//! limits in one place avoids a cyclic dependency between those two consumers.

use core::sync::atomic::{AtomicI32, Ordering};

pub mod mqueue;

pub(crate) mod msg;
mod permission;
pub(crate) mod sem;
pub mod shm;

pub use permission::IpcPerm;

static IPC_ID: AtomicI32 = AtomicI32::new(0);

pub(crate) fn next_ipc_id() -> i32 {
    IPC_ID.fetch_add(1, Ordering::Relaxed)
}

pub(crate) const MSG_IDS: usize = 0;
pub(crate) const SEM_IDS: usize = 1;
pub(crate) const SHM_IDS: usize = 2;

/// Registries reserve the low 15 bits for stable enumeration slots. A
/// checkpoint hint is consumed once, including when that slot is occupied.
pub(crate) fn allocate_id(
    task: &crate::task::UserTaskRef,
    kind: usize,
    count: usize,
    limit: usize,
    sequence: &mut u16,
    occupied: impl Fn(i32) -> bool,
) -> crate::StarryResult<i32> {
    if count >= limit {
        return Err(crate::Errno::ENOSPC.into());
    }
    let ns = &task.as_thread().proc_data.namespace_snapshot().ipc_ns;
    let hint = core::mem::replace(&mut ns.lock_irqsave().next_ids[kind], -1);
    if hint >= 0 && !occupied(hint & 0x7fff) {
        *sequence = ((hint >> 15) as u16).wrapping_add(1);
        return Ok(hint);
    }
    let index = (0..=count as i32)
        .find(|&index| !occupied(index))
        .ok_or(crate::Errno::ENOSPC)?;
    let id = (i32::from(*sequence) << 15) | index;
    *sequence = sequence.wrapping_add(1);
    Ok(id)
}

pub(crate) fn now() -> i64 {
    ax_runtime::hal::time::wall_time().as_secs() as i64
}
