//! Bounded timer-IRQ sampling. Copy registers and frames before deferring work.

use alloc::{boxed::Box, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};

use ax_lazyinit::LazyInit;
use ax_runtime::hal::irq::InterruptedPrivilege;

const DEPTH: usize = 8;
const INTERVAL_NS: u64 = 50_000_000;
static NEXT_SAMPLE: LazyInit<Box<[AtomicU64]>> = LazyInit::new();

#[derive(Clone, Copy)]
#[repr(C)]
pub(super) struct CpuSampleRecord {
    pub timestamp_ns: u64,
    pub pid_tgid: u64,
    pub runtime_id: u64,
    pub cpu: u64,
    pub user: u64,
    pub depth: u64,
    pub stop: u64,
    pub ips: [u64; DEPTH],
}

pub(super) fn install() {
    NEXT_SAMPLE.init_once(
        (0..ax_runtime::hal::cpu_num())
            .map(|_| AtomicU64::new(0))
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    );
    ax_runtime::diagnostics::install_cpu_sample_hook(sample_irq);
    super::gate::register(
        &__cpu_sample,
        ax_runtime::diagnostics::publish_cpu_sample_gate,
    );
}

fn sample_irq() {
    let Some(context) = ax_runtime::hal::irq::interrupted_context() else {
        return;
    };
    let cpu = ax_runtime::hal::percpu::this_cpu_id();
    let now = ax_runtime::hal::time::monotonic_time_nanos();
    let Some(next) = NEXT_SAMPLE.get().and_then(|slots| slots.get(cpu)) else {
        return;
    };
    // Only this IRQ-disabled CPU writes its own rate-limit slot.
    if now < next.load(Ordering::Relaxed) {
        return;
    }
    next.store(now.saturating_add(INTERVAL_NS), Ordering::Relaxed);
    let pid_tgid = crate::task::try_current_user_irq_view().map_or(0, |task| task.pid_tgid());
    let runtime_id =
        ax_runtime::task::thread::current::current_thread_id().map_or(0, |id| id.as_u64());
    let user = context.privilege == InterruptedPrivilege::User;
    let (ips, depth, stop) = stack(context.pc, context.sp, context.fp, user);
    super::sched::publish_cpu(CpuSampleRecord {
        timestamp_ns: now,
        pid_tgid,
        runtime_id,
        cpu: cpu as u64,
        user: u64::from(user),
        depth,
        stop,
        ips,
    });
}

pub(crate) fn user_fp(context: &ax_runtime::hal::cpu::user::UserContext) -> usize {
    #[cfg(not(target_arch = "aarch64"))]
    {
        context.backtrace_registers().fp
    }
    #[cfg(target_arch = "aarch64")]
    {
        let _ = context;
        0
    }
}

pub(crate) fn syscall_stack(
    context: &ax_runtime::hal::cpu::user::UserContext,
    id: i64,
) -> [u64; DEPTH] {
    if id != 98 || !enabled() {
        return [0; DEPTH];
    }
    stack(context.ip(), context.sp(), user_fp(context), true).0
}

fn user_address(address: usize, len: usize) -> bool {
    address >= crate::config::USER_SPACE_BASE
        && address.checked_add(len).is_some_and(|end| {
            end <= crate::config::USER_SPACE_BASE + crate::config::USER_SPACE_MAX_SIZE
        })
}

fn word(address: usize, user: bool) -> Option<u64> {
    if !address.is_multiple_of(8) {
        return None;
    }
    if user {
        if !user_address(address, 8) {
            return None;
        }
        // SAFETY: both aligned words are inside the active user's range.
        // The IRQ/syscall owner retains that MM. Nofault reads never sleep,
        // allocate, or resolve a concurrently unmapped stack page.
        let low = unsafe { ax_cpu::user::user_read_u32(address as *const u32) }.ok()?;
        let high = unsafe { ax_cpu::user::user_read_u32((address + 4) as *const u32) }.ok()?;
        Some(u64::from(low) | (u64::from(high) << 32))
    } else {
        if user_address(address, 8) {
            return None;
        }
        let mut value = 0u64;
        // SAFETY: the frame walk bounds the address to the interrupted stack
        // interval; the destination is initialized local storage. Exceptions
        // from absent mappings are recovered without dereferencing Rust refs.
        unsafe {
            ax_cpu::kernel_access::copy_from_kernel_nofault(
                core::ptr::from_mut(&mut value).cast(),
                address as *const u8,
                8,
            )
        }
        .ok()?;
        Some(value)
    }
}

fn stack(pc: usize, sp: usize, mut fp: usize, user: bool) -> ([u64; DEPTH], u64, u64) {
    let mut ips = [0; DEPTH];
    ips[0] = pc as u64;
    let mut depth = 1;
    let Some(top) = sp.checked_add(1 << 20) else {
        return (ips, depth, 1);
    };
    while depth < DEPTH as u64 {
        #[cfg(any(target_arch = "riscv64", target_arch = "loongarch64"))]
        let address = fp.checked_sub(16);
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        let address = Some(fp);
        let Some(address) =
            address.filter(|address| *address >= sp && *address <= top.saturating_sub(16))
        else {
            return (ips, depth, 1);
        };
        let Some(next) = word(address, user) else {
            return (ips, depth, 2);
        };
        let Some(ip) = word(address + 8, user) else {
            return (ips, depth, 2);
        };
        if next <= fp as u64 || ip == 0 {
            return (ips, depth, 1);
        }
        if user != user_address(ip as usize, 1) {
            return (ips, depth, 3);
        }
        ips[depth as usize] = ip;
        depth += 1;
        fp = next as usize;
    }
    (ips, depth, 0)
}

ax_tracepoint::define_event_trace!(
    cpu_sample,
    TP_kops(crate::tracepoint::KernelTraceAux),
    TP_system(venuos),
    TP_PROTO(record: &CpuSampleRecord),
    TP_STRUCT__entry {
        context: [u64; 7],
        ips: [u64; DEPTH],
    },
    TP_fast_assign {
        context: [
            record.timestamp_ns,
            record.pid_tgid,
            record.runtime_id,
            record.cpu,
            record.user,
            record.depth,
            record.stop
        ],
        ips: record.ips,
    },
    TP_ident(__entry),
    TP_printk({
        alloc::format!(
            "timestamp_ns={} pid_tgid={} pc={:#x} user={} depth={}",
            __entry.context[0],
            __entry.context[1],
            __entry.ips[0],
            __entry.context[4],
            __entry.context[5]
        )
    })
);

pub(super) fn replay(record: &CpuSampleRecord) {
    trace_cpu_sample(record);
}

ax_tracepoint::define_event_trace!(
    process_exec,
    TP_kops(crate::tracepoint::KernelTraceAux),
    TP_system(venuos),
    TP_PROTO(runtime_id: u64, identity: u64, entry: u64, path: &str),
    TP_STRUCT__entry {
        timestamp_ns: u64,
        runtime_id: u64,
        identity: u64,
        entry: u64,
        truncated: u64,
        path: [u8; 64]
    },
    TP_fast_assign {
        timestamp_ns: ax_runtime::hal::time::monotonic_time_nanos(),
        runtime_id: runtime_id,
        identity: identity,
        entry: entry,
        truncated: u64::from(path.len() >= 64),
        path: {
            let mut bytes = [0; 64];
            let len = path.len().min(63);
            bytes[..len].copy_from_slice(&path.as_bytes()[..len]);
            bytes
        },
    },
    TP_ident(__entry),
    TP_printk({
        alloc::format!(
            "runtime_id={} entry={:#x}",
            __entry.runtime_id,
            __entry.entry
        )
    })
);

pub(crate) fn exec(current: &crate::task::UserTaskRef, entry: u64) {
    if !__process_exec.key_is_enabled() {
        return;
    }
    let identity = crate::task::try_current_user_irq_view().map_or(0, |task| task.pid_tgid());
    let path = current.as_thread().proc_data.exe_path();
    trace_process_exec(current.id().as_u64(), identity, entry, &path);
}

pub(super) fn legacy_enabled() -> bool {
    __cpu_sample.key_is_enabled()
}
fn enabled() -> bool {
    legacy_enabled() || super::sched::native_capture()
}
