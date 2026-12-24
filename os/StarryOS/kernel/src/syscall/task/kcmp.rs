//! Compare the identities of live task resources without exposing addresses.

use alloc::sync::Arc;
use core::{cmp::Ordering, hash::BuildHasher};

use ax_fs_ng::vfs::FS_CONTEXT;

use crate::{
    StarryError, StarryResult,
    file::{FD_TABLE, FileLike},
    task::{TidNumber, UserTaskRef, get_user_task_by_number},
};

const KCMP_FILE: u32 = 0;
const KCMP_VM: u32 = 1;
const KCMP_FILES: u32 = 2;
const KCMP_FS: u32 = 3;
const KCMP_SIGHAND: u32 = 4;
const KCMP_IO: u32 = 5;
const KCMP_SYSVSEM: u32 = 6;

/// PTRACE_MODE_READ_REALCREDS. A signal permission check alone does not
/// authorize observing a different process's file table.
pub(crate) fn check_resource_access(current: &UserTaskRef, target: &UserTaskRef) -> StarryResult {
    let caller = current.as_thread();
    let other = target.as_thread();
    if Arc::ptr_eq(&caller.proc_data, &other.proc_data) {
        return Ok(());
    }
    let cred = caller.cred();
    let caller_ns = caller.proc_data.namespace_snapshot();
    if cred.has_cap_sys_ptrace() && caller_ns.in_initial_user_ns() {
        return Ok(());
    }
    let target_cred = other.cred();
    if other.proc_data.dumpable() != 1
        || !Arc::ptr_eq(
            &caller_ns.user_ns,
            &other.proc_data.namespace_snapshot().user_ns,
        )
        || [target_cred.uid, target_cred.euid, target_cred.suid] != [cred.uid; 3]
        || [target_cred.gid, target_cred.egid, target_cred.sgid] != [cred.gid; 3]
        || target_cred.cap_permitted & !cred.cap_permitted != 0
    {
        return Err(StarryError::OperationNotPermitted);
    }
    Ok(())
}

// Keep one ordering per boot. Test equality on actual identities, since a
// hash collision means unordered (3), never shared (0).
fn compare(kind: u32, left: u64, right: u64) -> isize {
    static HASHER: ax_lazyinit::LazyLock<hashbrown::DefaultHashBuilder> =
        ax_lazyinit::LazyLock::new(Default::default);
    if left == right {
        return 0;
    }
    match HASHER
        .hash_one((kind, left))
        .cmp(&HASHER.hash_one((kind, right)))
    {
        Ordering::Less => 1,
        Ordering::Greater => 2,
        Ordering::Equal => 3,
    }
}

fn compare_arc<T: ?Sized>(kind: u32, left: &Arc<T>, right: &Arc<T>) -> isize {
    compare(
        kind,
        Arc::as_ptr(left) as *const () as u64,
        Arc::as_ptr(right) as *const () as u64,
    )
}

fn task(tid: u32) -> StarryResult<UserTaskRef> {
    get_user_task_by_number(TidNumber::try_from(tid).map_err(|_| StarryError::NoSuchProcess)?)
        .map_err(|_| StarryError::NoSuchProcess)
}

fn file(task: &UserTaskRef, fd: usize) -> StarryResult<Arc<dyn FileLike>> {
    let files = task.as_thread().clone_scope_item(&FD_TABLE);
    let file = files.read().get(fd).map(|entry| entry.inner.clone());
    file.ok_or(StarryError::BadFileDescriptor)
}

pub fn sys_kcmp(
    current: &UserTaskRef,
    pid1: u32,
    pid2: u32,
    kind: u32,
    index1: usize,
    index2: usize,
) -> StarryResult<isize> {
    let a = task(pid1)?;
    let b = task(pid2)?;
    check_resource_access(current, &a)?;
    check_resource_access(current, &b)?;
    let (ta, tb) = (a.as_thread(), b.as_thread());
    Ok(match kind {
        KCMP_FILE => compare_arc(kind, &file(&a, index1)?, &file(&b, index2)?),
        KCMP_VM => {
            let left = ta.proc_data.pin_aspace()?;
            let right = tb.proc_data.pin_aspace()?;
            compare(kind, left.id().get(), right.id().get())
        }
        KCMP_FILES => compare_arc(
            kind,
            &*ta.clone_scope_item(&FD_TABLE),
            &*tb.clone_scope_item(&FD_TABLE),
        ),
        KCMP_FS => {
            let left = ta
                .clone_scope_item(&FS_CONTEXT)
                .ok_or(StarryError::NoSuchProcess)?;
            let right = tb
                .clone_scope_item(&FS_CONTEXT)
                .ok_or(StarryError::NoSuchProcess)?;
            compare_arc(kind, &left, &right)
        }
        KCMP_SIGHAND => compare_arc(
            kind,
            &ta.proc_data.signal.actions(),
            &tb.proc_data.signal.actions(),
        ),
        KCMP_SYSVSEM => {
            let a = ta.clone_scope_item(&crate::ipc::sem::SEM_UNDO_LIST);
            let b = tb.clone_scope_item(&crate::ipc::sem::SEM_UNDO_LIST);
            compare(
                kind,
                a.as_ref().map_or(0, |l| Arc::as_ptr(l) as u64),
                b.as_ref().map_or(0, |l| Arc::as_ptr(l) as u64),
            )
        }
        KCMP_IO => {
            let a = ta.clone_scope_item(&super::schedule::IO_PRIORITY);
            let b = tb.clone_scope_item(&super::schedule::IO_PRIORITY);
            compare_arc(kind, &a, &b)
        }
        _ => return Err(StarryError::InvalidInput),
    })
}

#[cfg(all(test, not(axtest)))]
mod tests {
    use super::*;

    #[test]
    fn independent_objects_are_distinct_and_order_is_reversible() {
        let left = Arc::new(1);
        let right = Arc::new(1);
        assert_eq!(compare_arc(KCMP_FILE, &left, &left.clone()), 0);
        let ab = compare_arc(KCMP_FILE, &left, &right);
        let ba = compare_arc(KCMP_FILE, &right, &left);
        assert!(matches!((ab, ba), (1, 2) | (2, 1) | (3, 3)));
    }
}
