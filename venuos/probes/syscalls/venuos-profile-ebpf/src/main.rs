#![no_std]
#![no_main]

use aya_ebpf::{
    helpers::{bpf_get_current_pid_tgid, bpf_get_smp_processor_id, bpf_ktime_get_ns},
    macros::{map, tracepoint},
    maps::{Array, HashMap, PerCpuArray},
    programs::TracePointContext,
};
use venuos_profile_common::{
    Counters, EXCLUDED_TID, EXPECTED_GETPGID, GATE, GETPGID, LATENCY, Pending, SAMPLE_MASK,
    SELF_TEST, SYSCALL_ID_OFFSET, SYSCALLS,
};

#[map]
static CONFIG: Array<u64> = Array::with_max_entries(6, 0);
#[map]
static COUNTERS: PerCpuArray<Counters> = PerCpuArray::with_max_entries(SYSCALLS, 0);
#[map]
static PENDING: HashMap<u64, Pending> = HashMap::with_max_entries(32768, 0);
#[map]
static PADDED: PerCpuArray<[u8; 3]> = PerCpuArray::with_max_entries(1, 0);
#[map]
static LOST: PerCpuArray<u64> = PerCpuArray::with_max_entries(2, 0);
#[map]
static FAILURE: PerCpuArray<[u64; 3]> = PerCpuArray::with_max_entries(1, 0);
#[map]
static TERMINATED: PerCpuArray<u64> = PerCpuArray::with_max_entries(1, 0);

#[inline(always)]
fn config(index: u32) -> u64 {
    CONFIG.get(index).copied().unwrap_or(0)
}

#[inline(always)]
fn current() -> Option<u64> {
    if config(GATE) == 0 {
        return None;
    }
    let identity = bpf_get_current_pid_tgid();
    if identity as u32 == config(EXCLUDED_TID) as u32 {
        return None;
    }
    Some(identity)
}

#[inline(always)]
fn counters(sysno: u32) -> Option<Counters> {
    // The VM execution guard pins the current CPU and excludes IRQ
    // reentry. Array storage is fixed for the program's lifetime; userspace
    // never updates these slots. Copy before invoking another map helper.
    COUNTERS.get(sysno).copied()
}

#[inline(always)]
fn lost(index: u32) {
    // The same pinned-CPU, immutable-allocation contract as COUNTERS.
    let value = LOST.get(index).copied().unwrap_or(0);
    let _ = LOST.set(index, value.wrapping_add(1), 0);
}

#[tracepoint]
pub fn syscall_entry(ctx: TracePointContext) -> u32 {
    let Some(identity) = current() else { return 0 };
    // SAFETY: raw_syscalls:sys_enter provides a signed 64-bit syscall id at
    // byte 8, after the common header. No architecture register layout is used.
    let Ok(sysno) = (unsafe { ctx.read_at::<i64>(SYSCALL_ID_OFFSET) }) else {
        return 0;
    };
    if !(0..i64::from(SYSCALLS)).contains(&sysno) {
        return 0;
    }
    let self_test = config(SELF_TEST) != 0;
    if self_test && sysno == i64::from(GETPGID) {
        // SAFETY: argument 1 is at byte 24 in this cooked tracepoint sample.
        // The controlled caller passes its expected root TGID/TID in this
        // unused syscall argument; getpgid itself consumes only argument 0.
        let expected = unsafe { ctx.read_at::<u64>(24) };
        if expected != Ok(identity) {
            lost(1);
            return 0;
        }
    }
    let Some(mut row) = counters(sysno as u32) else {
        return 0;
    };
    row[0] = row[0].wrapping_add(1);
    if self_test && row[0] == 1 {
        // SAFETY: this helper reads the pinned CPU id and takes no pointers.
        let cpu = unsafe { bpf_get_smp_processor_id() } as u8;
        let _ = PADDED.set(0, [0xa5, 0x5a, cpu], 0);
    }
    let _ = COUNTERS.set(sysno as u32, row, 0);
    if config(LATENCY) != 0 {
        // A previous sample must finish before this thread enters again.
        // SAFETY: only the current thread owns this identity-keyed sample.
        if unsafe { PENDING.get(identity).is_some() } {
            lost(0);
            let _ = PENDING.remove(identity);
        }
    }
    if config(LATENCY) != 0 && row[0] & config(SAMPLE_MASK) == 0 {
        // SAFETY: the monotonic-time helper has no pointer arguments.
        let expected_return = if self_test && sysno == i64::from(GETPGID) {
            // SAFETY: argument 0 follows the syscall id at byte 16.
            match unsafe { ctx.read_at::<i64>(16) } {
                Ok(-1) => (-3_i64) as u64, // ESRCH for the controlled invalid PID.
                Ok(0) => config(EXPECTED_GETPGID),
                Ok(actual) => {
                    let _ = FAILURE.set(0, [1, u64::MAX, actual as u64], 0);
                    lost(1);
                    return 0;
                }
                Err(_) => {
                    lost(1);
                    return 0;
                }
            }
        } else {
            0
        };
        let pending = [sysno as u64, unsafe { bpf_ktime_get_ns() }, expected_return];
        if PENDING.insert(identity, pending, 0).is_err() {
            lost(0);
        }
    }
    0
}

#[tracepoint]
pub fn syscall_return(ctx: TracePointContext) -> u32 {
    let Some(identity) = current() else { return 0 };
    // SAFETY: only this task writes its identity-keyed pending entry. Copy it
    // while executing on the pinned CPU, before removing the map element.
    let Some([sysno, start, expected_return]) = (unsafe { PENDING.get(identity).copied() }) else {
        return 0;
    };
    if PENDING.remove(identity).is_err() {
        lost(1);
        return 0;
    }
    // SAFETY: cooked raw_syscalls:sys_exit places its signed id at byte 8.
    if unsafe { ctx.read_at::<i64>(SYSCALL_ID_OFFSET) } != Ok(sysno as i64) {
        lost(1);
        return 0;
    }
    if config(SELF_TEST) != 0 && sysno == u64::from(GETPGID) {
        // SAFETY: the signed return value follows id at byte 16.
        let actual = unsafe { ctx.read_at::<i64>(16) };
        if actual != Ok(expected_return as i64) {
            let _ = FAILURE.set(0, [2, expected_return, actual.unwrap_or(0) as u64], 0);
            lost(1);
            return 0;
        }
    }
    // SAFETY: the monotonic-time helper has no pointer arguments.
    let elapsed = unsafe { bpf_ktime_get_ns() }.wrapping_sub(start);
    let Some(mut row) = counters(sysno as u32) else {
        return 0;
    };
    row[1] = row[1].wrapping_add(1);
    row[2] = row[2].wrapping_add(elapsed);
    row[3] = row[3].max(elapsed);
    let _ = COUNTERS.set(sysno as u32, row, 0);
    0
}

#[tracepoint]
pub fn syscall_terminated(_ctx: TracePointContext) -> u32 {
    let Some(identity) = current() else { return 0 };
    // SAFETY: the exiting thread owns its identity-keyed sample. The process
    // exit event precedes task identity retirement and cannot race that task.
    if unsafe { PENDING.get(identity).is_none() } {
        return 0;
    }
    if PENDING.remove(identity).is_err() {
        lost(1);
        return 0;
    }
    let count = TERMINATED.get(0).copied().unwrap_or(0);
    if TERMINATED.set(0, count.wrapping_add(1), 0).is_err() {
        lost(1);
    }
    0
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    // All indexes and helper results above are checked; no reachable panic path.
    unsafe { core::hint::unreachable_unchecked() }
}

#[unsafe(link_section = "license")]
#[unsafe(no_mangle)]
static LICENSE: [u8; 13] = *b"Dual MIT/GPL\0";
