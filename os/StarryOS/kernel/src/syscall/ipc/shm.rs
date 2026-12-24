use alloc::sync::Arc;

use ax_memory_addr::{PAGE_SIZE_4K, VirtAddr, VirtAddrRange};
use ax_runtime::hal::paging::MappingFlags;
use bytemuck::AnyBitPattern;
use linux_raw_sys::general::*;

use super::{
    IPC_CREAT, IPC_EXCL, IPC_INFO, IPC_PRIVATE, IPC_RMID, IPC_SET, IPC_STAT, SHM_INFO, SHM_STAT,
};
use crate::{
    StarryError,
    ipc::{
        next_ipc_id,
        shm::{
            LOCKED, SHM_MANAGER, SHMALL, ShmAttachPreparation, ShmCreation, ShmSegment, ShmidDs,
        },
    },
    mm::{AddressSpaceMutationOutcome, MappingOperation, UserPtr, VmMutPtr, VmPtr},
    sync::Mutex,
};

bitflags::bitflags! {
    /// flags for sys_shmat
    #[derive(Debug)]
    struct ShmAtFlags: u32 {
        /* attach read-only else read-write */
        const SHM_RDONLY = 0o10000;
        /* round attach address to SHMLBA */
        const SHM_RND = 0o20000;
        /* take-over region on attach */
        const SHM_REMAP = 0o40000;
        const SHM_EXEC = 0o100000;
    }
}

/// System-wide shared memory info returned by IPC_INFO.
#[repr(C)]
#[derive(Clone, Copy, AnyBitPattern, bytemuck::NoUninit)]
struct ShmInfo64 {
    shmmax: u64,
    shmmin: u64,
    shmmni: u64,
    shmseg: u64,
    shmall: u64,
}

/// Shared memory usage info returned by SHM_INFO.
#[repr(C)]
#[derive(Clone, Copy, AnyBitPattern, bytemuck::NoUninit)]
struct ShmInfo {
    used_ids: i32,
    _pad: i32,
    shm_tot: u64,
    shm_rss: u64,
    shm_swp: u64,
    swap_attempts: u64,
    swap_successes: u64,
}

pub fn sys_shmget(
    current: &crate::task::UserTaskRef,
    key: i32,
    size: usize,
    shmflg: usize,
) -> crate::StarryResult<isize> {
    let curr = current;
    let thread = curr.as_thread();
    let operator = thread.proc_data.identity().snapshot();
    let cred = thread.cred();
    let ns_id = thread
        .proc_data
        .namespace_snapshot()
        .ipc_ns
        .lock_irqsave()
        .ns_id;
    let mut shm_manager = SHM_MANAGER.lock();

    if key != IPC_PRIVATE {
        // A segment already exists for this key.
        if let Some(shmid) = shm_manager.get_shmid_by_key(key, ns_id) {
            // IPC_CREAT | IPC_EXCL requires the creation to fail when the
            // segment is already present. See Linux ipcget_public().
            if shmflg & IPC_CREAT as usize != 0 && shmflg & IPC_EXCL as usize != 0 {
                return Err(StarryError::AlreadyExists);
            }
            let shm_inner = shm_manager
                .get_inner_by_shmid(shmid, ns_id)
                .ok_or(StarryError::NotFound)?;
            let shm_inner = shm_inner.lock();
            let id = shm_inner.try_update(size)?;
            shm_inner
                .shmid_ds
                .shm_perm
                .check(&cred, shmflg as u32 & 0o777)?;
            return Ok(id);
        }

        // No segment exists for this key: create one only when IPC_CREAT
        // is requested, otherwise the lookup fails with ENOENT.
        if shmflg & IPC_CREAT as usize == 0 {
            return Err(StarryError::NotFound);
        }
    }

    // No hugetlb pool is configured. Never silently create a base-page
    // segment in response to an explicit hugetlb request.
    if shmflg & 0o4000 != 0 {
        return Err(StarryError::InvalidInput);
    }

    // Creating a new segment: its page-rounded size must be non-zero.
    if size == 0
        || size
            > thread
                .proc_data
                .namespace_snapshot()
                .ipc_ns
                .lock_irqsave()
                .shmmax
    {
        return Err(StarryError::InvalidInput);
    }

    // Create a new shm_inner
    let limit = thread
        .proc_data
        .namespace_snapshot()
        .ipc_ns
        .lock_irqsave()
        .shmmni;
    let id = shm_manager.allocate(current, ns_id, size.div_ceil(PAGE_SIZE_4K), limit)?;
    let shmid = next_ipc_id();
    let shm_inner = Arc::new(Mutex::new(ShmSegment::new(
        shmid,
        ShmCreation {
            key,
            size,
            shmflg,
            creator: operator,
            uid: cred.euid,
            gid: cred.egid,
            ns_id,
        },
    )));
    {
        let mut seg = shm_inner.lock();
        seg.public_id = id;
        seg.shmid_ds.shm_perm.seq = (id >> 15) as u16;
    }
    if key != IPC_PRIVATE {
        shm_manager.insert_key_shmid(key, ns_id, shmid);
    }
    shm_manager.insert_shmid_inner(shmid, shm_inner);

    Ok(id as isize)
}

pub fn sys_shmat(
    current: &crate::task::UserTaskRef,
    shmid: i32,
    addr: usize,
    shmflg: u32,
) -> crate::StarryResult<isize> {
    let shm_flg = ShmAtFlags::from_bits_truncate(shmflg);

    let curr = current;
    let proc_data = &curr.as_thread().proc_data;
    let pid = proc_data.proc.pid();
    let owner = proc_data.identity().id();
    let operator = proc_data.identity().snapshot();

    info!("shmat pid={pid} shmid={shmid} enter");

    let ns_id = proc_data.namespace_snapshot().ipc_ns.lock_irqsave().ns_id;
    let preparation = ShmAttachPreparation::prepare(shmid, ns_id)?;
    let readonly = shm_flg.contains(ShmAtFlags::SHM_RDONLY);
    let execute = shm_flg.contains(ShmAtFlags::SHM_EXEC);
    preparation.check(
        &curr.as_thread().cred(),
        if readonly { 4 } else { 6 } | u32::from(execute),
    )?;
    // LoongArch SHMLBA covers the largest supported base page size.
    let alignment = if cfg!(target_arch = "loongarch64") {
        65536
    } else {
        PAGE_SIZE_4K
    };
    let start_aligned = if shm_flg.contains(ShmAtFlags::SHM_RND) {
        addr & !(alignment - 1)
    } else {
        ax_memory_addr::align_down_4k(addr)
    };
    if addr != start_aligned && !shm_flg.contains(ShmAtFlags::SHM_RND) {
        return Err(StarryError::InvalidInput);
    }
    if shm_flg.contains(ShmAtFlags::SHM_REMAP) {
        return Err(StarryError::InvalidInput);
    }
    let mapping = preparation.mapping()?;
    let mut mapping_flags = mapping.flags;
    if shm_flg.contains(ShmAtFlags::SHM_RDONLY) {
        mapping_flags.remove(MappingFlags::WRITE);
    }

    if execute {
        mapping_flags.insert(MappingFlags::EXECUTE);
    }
    let length = mapping.length;
    let aspace_arc = proc_data.pin_aspace()?;
    let (start_addr, outcome) = {
        let mut aspace = aspace_arc.lock();
        let range = VirtAddrRange::new(aspace.base(), aspace.end());
        let start_addr = if start_aligned == 0 {
            aspace
                // FreeAreaSearch requires its search span to be aligned too.
                // Round only the search span, never the actual mapping.
                .find_free_area(
                    aspace.base(),
                    length.next_multiple_of(alignment),
                    range,
                    alignment,
                )
                .or_else(|| aspace.find_free_area(aspace.base(), length, range, PAGE_SIZE_4K))
                .ok_or(StarryError::NoMemory)?
        } else {
            let requested = VirtAddr::from(start_aligned);
            if requested < aspace.base()
                || start_aligned
                    .checked_add(length)
                    .is_none_or(|end| end > aspace.end().as_usize())
                || aspace.find_free_area(requested, length, range, PAGE_SIZE_4K) != Some(requested)
            {
                return Err(StarryError::InvalidInput);
            }
            requested
        };
        let backend = MappingOperation::new_shared(start_addr, mapping.pages);
        let outcome = aspace.map_outcome(start_addr, length, mapping_flags, false, backend)?;
        // PublishedPendingTlb already owns a VMA; it must retain its attach
        // reference even if the syscall reports the pending TLB error.
        preparation.record_attachment(
            owner,
            operator,
            VirtAddrRange::from_start_size(start_addr, length),
        );
        (start_addr, outcome)
    };
    // Linux releases its temporary nattch reference after mmap_write_unlock.
    drop(preparation);
    match outcome {
        AddressSpaceMutationOutcome::Complete => Ok(start_addr.as_usize() as isize),
        AddressSpaceMutationOutcome::PublishedPendingTlb(error) => Err(error),
    }
}

pub fn sys_shmctl(
    current: &crate::task::UserTaskRef,
    shmid: i32,
    cmd: u32,
    buf: UserPtr<ShmidDs>,
) -> crate::StarryResult<isize> {
    const SHM_LOCK: i32 = 11;
    const SHM_UNLOCK: i32 = 12;
    const SHM_STAT_ANY: i32 = 15;
    let cmd = cmd as i32 & !0x100;
    if shmid < 0 {
        return Err(StarryError::InvalidInput);
    }

    let curr = current;
    let thread = curr.as_thread();
    let cred = thread.cred();
    let ns_id = thread
        .proc_data
        .nsproxy
        .lock_irqsave()
        .ipc_ns
        .lock_irqsave()
        .ns_id;
    let pid_observer = thread.active_pid_namespace().id();

    // IPC_INFO: system-wide shared memory limits (no segment lookup).
    if cmd == IPC_INFO {
        let max_idx = SHM_MANAGER.lock().highest(ns_id);
        let limit = thread
            .proc_data
            .namespace_snapshot()
            .ipc_ns
            .lock_irqsave()
            .shmmni as u64;
        let info = ShmInfo64 {
            shmmax: thread
                .proc_data
                .namespace_snapshot()
                .ipc_ns
                .lock_irqsave()
                .shmmax as u64,
            shmmin: 1,
            shmmni: limit,
            shmseg: limit,
            shmall: SHMALL as u64,
        };
        let ptr = buf.as_ptr() as *mut ShmInfo64;
        ptr.vm_write(current, info)?;

        return Ok(max_idx);
    }

    // SHM_INFO: shared memory usage statistics for this namespace.
    if cmd == SHM_INFO {
        let manager = SHM_MANAGER.lock();
        let max_idx = manager.highest(ns_id);
        let (used_ids, shm_tot, shm_rss) = manager.namespace_usage(ns_id);
        drop(manager);
        let info = ShmInfo {
            used_ids,
            _pad: 0,
            shm_tot,
            shm_rss,
            shm_swp: 0,
            swap_attempts: 0,
            swap_successes: 0,
        };
        let ptr = buf.as_ptr() as *mut ShmInfo;
        ptr.vm_write(current, info)?;

        return Ok(max_idx);
    }

    // SHM_STAT: return the shmid_ds for the shmid at the given index,
    // counting only segments in this namespace.
    if matches!(cmd, SHM_STAT | SHM_STAT_ANY) {
        let (actual_shmid, shmid_ds) = {
            let shm_manager = SHM_MANAGER.lock();
            let (actual_shmid, inner) = shm_manager
                .segment_at(ns_id, shmid as usize)
                .ok_or(StarryError::InvalidInput)?;
            let guard = inner.lock();
            if cmd == SHM_STAT {
                guard.shmid_ds.shm_perm.check(&cred, 4)?;
            }
            (actual_shmid, guard.status(pid_observer))
        };
        buf.as_ptr().vm_write(current, shmid_ds)?;
        return Ok(actual_shmid as isize);
    }

    if cmd == IPC_RMID {
        // If no processes are attached, destroy the segment immediately.
        // Otherwise mark it for deferred destruction and remove the key
        // mapping so future shmget() calls won't find it. See Linux
        // do_shm_rmid() in ipc/shm.c.
        let mut manager = SHM_MANAGER.lock();
        let seg = manager
            .get_inner_by_shmid(shmid, ns_id)
            .ok_or(StarryError::InvalidInput)?;
        seg.lock().shmid_ds.shm_perm.owner(&cred)?;
        manager.mark_for_removal(shmid, ns_id)?;
        return Ok(0);
    }

    // Copy IPC_SET input before taking shared-memory metadata locks. User
    // memory access can fault and sleep, so it must not retain these locks.
    let requested = if cmd == IPC_SET {
        Some((buf.as_ptr() as *const ShmidDs).vm_read(current)?)
    } else {
        None
    };

    let manager = SHM_MANAGER.lock();
    let seg = manager
        .get_inner_by_shmid(shmid, ns_id)
        .ok_or(StarryError::InvalidInput)?;
    let locked = if cmd == SHM_LOCK && !cred.has_cap_ipc_lock() {
        manager.locked_bytes(cred.uid)
    } else {
        0
    };
    let mut seg = seg.lock();
    if let Some(requested) = requested {
        seg.shmid_ds.shm_perm.owner(&cred)?;
        if requested.shm_perm.uid == u32::MAX || requested.shm_perm.gid == u32::MAX {
            return Err(StarryError::InvalidInput);
        }
        seg.shmid_ds.shm_perm.update_from_user(&requested.shm_perm);
        seg.shmid_ds.shm_ctime = crate::ipc::now();
        return Ok(0);
    }
    if matches!(cmd, SHM_LOCK | SHM_UNLOCK) {
        // The backing is non-swappable. Charge the whole segment, including
        // unpopulated pages, when an owner requests a residency guarantee.
        let p = &seg.shmid_ds.shm_perm;
        if !cred.has_cap_ipc_lock() {
            if cred.euid != p.uid && cred.euid != p.cuid {
                return Err(StarryError::OperationNotPermitted);
            }
            if cmd == SHM_LOCK && seg.locked_by.is_none() {
                let limit = thread.proc_data.rlimit_current(RLIMIT_MEMLOCK);
                if limit == 0 {
                    return Err(StarryError::OperationNotPermitted);
                }
                if (locked + seg.page_num * PAGE_SIZE_4K) as u64 > limit {
                    return Err(StarryError::NoMemory);
                }
            }
        }
        if cmd == SHM_LOCK {
            seg.locked_by.get_or_insert(cred.uid);
            seg.shmid_ds.shm_perm.mode |= LOCKED;
        } else {
            seg.locked_by = None;
            seg.shmid_ds.shm_perm.mode &= !LOCKED;
        }
        return Ok(0);
    }
    if cmd != IPC_STAT {
        return Err(StarryError::InvalidInput);
    }
    seg.shmid_ds.shm_perm.check(&cred, 4)?;
    let output = seg.status(pid_observer);
    drop(seg);
    drop(manager);
    buf.as_ptr().vm_write(current, output)?;
    Ok(0)
}

// Garbage collection for shared memory:
// 1. when the process call sys_shmdt, delete everything related to shmaddr,
//    including map 'shmid_vaddr';
// 2. when the last process detach the shared memory and this shared memory was
//    specified with IPC_RMID, delete everything related to this shared memory,
//    including all the 3 maps;
// 3. when a process exit, delete everything related to this process, including
//    2 maps: 'shmid_vaddr' and 'shmid_inner';
//
// The attach between the process and the shared memory occurs in sys_shmat,
//  and the detach occurs in sys_shmdt, or when the process exits.

// Note: all the below delete functions only delete the mapping between the
// shm_id and the shm_inner,   but the shm_inner is not deleted or modifyed!
pub fn sys_shmdt(current: &crate::task::UserTaskRef, shmaddr: usize) -> crate::StarryResult<isize> {
    let shmaddr = VirtAddr::from(shmaddr);

    let curr = current;
    let proc_data = &curr.as_thread().proc_data;
    let pid = proc_data.proc.pid();
    let owner = proc_data.identity().id();
    let operator = proc_data.identity().snapshot();

    info!("shmdt pid={pid} addr={shmaddr:?} enter");

    // Serialize lookup, unmapping and bookkeeping against fork and other detaches.
    let aspace_arc = proc_data.pin_aspace()?;
    let mut aspace = aspace_arc.lock();
    // Look up shmid and grab the inner Arc while holding SHM_MANAGER.
    let (shmid, shm_inner_arc) = {
        let shm_manager = SHM_MANAGER.lock();
        let shmid = shm_manager
            .get_shmid_by_vaddr(owner, shmaddr)
            .ok_or(StarryError::InvalidInput)?;
        let shm_inner_arc = shm_manager
            .get_inner_by_shmid_unchecked(shmid)
            .ok_or(StarryError::InvalidInput)?;
        (shmid, shm_inner_arc)
    };

    // Snapshot the mapped range for this process.
    let va_range = {
        info!("shmdt pid={pid} lock shm_inner for range");
        let shm_inner = shm_inner_arc.lock();
        shm_inner
            .get_addr_range_by_start(owner, shmaddr)
            .ok_or(StarryError::InvalidInput)?
    };

    // Unmap while only holding the aspace lock.
    let pending_tlb_error = {
        match aspace.unmap_outcome(va_range.start, va_range.size())? {
            AddressSpaceMutationOutcome::Complete => None,
            AddressSpaceMutationOutcome::PublishedPendingTlb(error) => Some(error),
        }
    };

    // Reacquire SHM_MANAGER then shm_inner for bookkeeping, matching
    // the global lock ordering.
    info!("shmdt pid={pid} lock shm_manager for bookkeeping");
    let mut shm_manager = SHM_MANAGER.lock();
    shm_manager.remove_shmaddr(owner, shmaddr);
    let mut shm_inner = shm_inner_arc.lock();

    // detach_process_range returns false if clear_proc_shm already detached
    // this pid (race during process exit).
    if shm_inner.detach_process_range(owner, operator, shmaddr)
        && shm_inner.rmid
        && shm_inner.attach_count() == 0
    {
        drop(shm_inner);
        shm_manager.remove_shmid(shmid);
    }

    match pending_tlb_error {
        Some(error) => Err(error),
        None => Ok(0),
    }
}
