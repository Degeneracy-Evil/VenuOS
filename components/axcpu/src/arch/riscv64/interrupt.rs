//! Local interrupt operations.

pub use riscv::{CoreInterruptNumber, InterruptNumber, interrupt::Interrupt};

pub use super::asm::{
    disable_irqs, enable_irqs, halt, irqs_enabled, wait_for_irqs, wait_for_irqs_disabled,
};

#[inline]
pub(crate) fn save_and_disable_irqs_native() -> bool {
    const SSTATUS_SIE: usize = 1 << 1;
    let previous: usize;
    // SAFETY: as with the other supervisor IRQ primitives, this runs in S-mode.
    // The immediate clears only SIE and returns the complete prior status.
    // Keep the memory clobber to order critical-section accesses at the boundary.
    unsafe {
        core::arch::asm!(
            "csrrci {previous}, sstatus, {sie}",
            previous = out(reg) previous,
            sie = const SSTATUS_SIE,
            options(nostack),
        );
    }
    previous & SSTATUS_SIE != 0
}

/// Enables a CPU-local supervisor interrupt source.
///
/// # Safety
/// The caller must have installed the source's trap handler and established
/// that delivering this source cannot violate a critical section.
pub unsafe fn enable_source(source: Interrupt) {
    // SAFETY: the caller owns the source and its interrupt-delivery contract.
    unsafe { riscv::interrupt::enable_interrupt(source) };
}

/// Disables a CPU-local supervisor source without changing global IRQ state.
pub fn disable_source(source: Interrupt) {
    riscv::interrupt::disable_interrupt(source);
}
