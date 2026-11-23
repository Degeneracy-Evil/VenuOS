//! Local interrupt operations.

pub use super::asm::{
    disable_irqs, enable_irqs, halt, irqs_enabled, set_timer_irq_enabled, wait_for_irqs,
    wait_for_irqs_disabled,
};

#[inline]
pub(crate) fn save_and_disable_irqs_native() -> bool {
    const CRMD_IE: usize = 1 << 2;
    let mut previous = 0usize;
    // SAFETY: the kernel owns the PLV0 CRMD interrupt state. The exchange mask
    // changes only IE, preserving privilege and every other CRMD bit. Keep the
    // memory clobber so critical-section accesses cannot cross this boundary.
    unsafe {
        core::arch::asm!(
            "csrxchg {previous}, {mask}, 0x0",
            previous = inout(reg) previous,
            mask = in(reg) CRMD_IE,
            options(nostack),
        );
    }
    previous & CRMD_IE != 0
}
