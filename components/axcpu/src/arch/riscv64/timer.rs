//! CPU view of the platform time counter.

use core::{
    mem::offset_of,
    sync::atomic::{AtomicUsize, Ordering},
};

use super::local_state::CpuEntryState;

/// Detects supervisor timer-comparator access on the current CPU.
///
/// The result is CPU-local: an unavailable extension or missing firmware grant
/// leaves comparator writes disabled so the platform can use SBI instead.
///
/// # Safety
/// Run during this CPU's offline timer initialization with its CPU area bound
/// and local interrupts disabled. Retain that binding and supervisor access
/// permissions until the timer source is retired.
pub unsafe fn init_compare() -> bool {
    let available = super::capability::has_timer_compare();
    // SAFETY: the offline owner exclusively initializes its bound CPU reserve;
    // no IRQ or remote path can access this CPU-owned field during publication.
    unsafe { &*compare_available_ptr() }.store(usize::from(available), Ordering::Relaxed);
    available
}

/// Writes an absolute timer deadline when this CPU supports Sstc.
///
/// Returns false without changing the comparator if local initialization did
/// not grant direct access. `u64::MAX` disarms the comparator.
///
/// # Safety
/// Own the local timer source on the bound CPU with interrupts disabled and
/// migration excluded. Its successful initialization and supervisor CSR
/// permissions must remain valid for the entire operation.
#[inline]
pub unsafe fn try_set_compare(deadline_ticks: u64) -> bool {
    // SAFETY: the timer owner retains the fixed CPU binding and IRQ exclusion;
    // initialization precedes online use and no remote path writes this field.
    if unsafe { &*compare_available_ptr() }.load(Ordering::Relaxed) == 0 {
        return false;
    }
    // SAFETY: this CPU's probe established supervisor access to STIMECMP and
    // the caller exclusively owns the comparator. Keep the compiler clobber.
    unsafe {
        core::arch::asm!("csrw 0x14d, {}", in(reg) deadline_ticks, options(nostack));
    }
    true
}

unsafe fn compare_available_ptr() -> *const AtomicUsize {
    let address: usize;
    // SAFETY: the caller retains a bound CPU area with IRQs disabled. The
    // kernel mode selects exactly the same base as the trap-entry assembly.
    unsafe {
        #[cfg(kernel_tls)]
        core::arch::asm!(
            "csrr {address}, sscratch",
            "addi {address}, {address}, %lo(__AX_CPU_AREA_ARCH_STATE_OFFSET + {field})",
            address = out(reg) address,
            field = const offset_of!(CpuEntryState, timer_compare_available),
            options(nostack),
        );
        #[cfg(not(kernel_tls))]
        core::arch::asm!(
            ".option push",
            ".option norelax",
            "ld {address}, %lo(__AX_CPU_TASK_CPU_BASE_OFFSET)(tp)",
            "addi {address}, {address}, %lo(__AX_CPU_AREA_ARCH_STATE_OFFSET + {field})",
            ".option pop",
            address = out(reg) address,
            field = const offset_of!(CpuEntryState, timer_compare_available),
            options(nostack),
        );
    }
    address as *const AtomicUsize
}

/// Reads the 64-bit time CSR. Its frequency is supplied by the platform.
#[inline]
pub fn read_counter() -> u64 {
    let ticks;
    // SAFETY: the supervisor execution environment grants access to time.
    // Reading this CSR does not change timer or interrupt state.
    unsafe {
        core::arch::asm!("csrr {ticks}, time", ticks = out(reg) ticks, options(nomem, nostack));
    }
    ticks
}

/// Reads the architectural fixed cycle counter granted by the execution environment.
#[inline]
pub fn read_cycle_counter() -> u64 {
    let value;
    // SAFETY: the supervisor execution environment grants fixed-counter access.
    unsafe {
        core::arch::asm!("csrr {}, cycle", out(reg) value, options(nostack));
    }
    value
}

/// Reads the architectural fixed retired-instruction counter granted by the execution environment.
#[inline]
pub fn read_instruction_counter() -> u64 {
    let value;
    // SAFETY: the supervisor execution environment grants fixed-counter access.
    unsafe {
        core::arch::asm!("csrr {}, instret", out(reg) value, options(nostack));
    }
    value
}

/// Returns whether supervisor timer interrupt delivery is locally enabled.
pub fn irq_enabled() -> bool {
    let sie: usize;
    // SAFETY: supervisor code may read its local interrupt enable bank.
    unsafe {
        core::arch::asm!("csrr {}, sie", out(reg) sie, options(nostack));
    }
    sie & (1 << 5) != 0
}

/// Changes supervisor timer interrupt delivery without changing global SIE.
///
/// # Safety
/// Before enabling, the platform must install a matching handler and retain
/// the timer source owner until delivery is disabled and acknowledged.
pub unsafe fn set_irq_enabled(enabled: bool) {
    // SAFETY: only the caller-owned supervisor timer source is modified.
    unsafe {
        if enabled {
            core::arch::asm!("csrs sie, {}", in(reg) 1usize << 5, options(nostack));
        } else {
            core::arch::asm!("csrc sie, {}", in(reg) 1usize << 5, options(nostack));
        }
    }
}
