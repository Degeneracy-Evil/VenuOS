//! CPU-local interrupt control.

pub use crate::arch::current::interrupt::*;

/// Saves the local IRQ enable bit and disables local IRQ delivery.
///
/// Returns whether IRQs were enabled immediately before disabling them. This
/// does not enter a scheduler guard or change individual interrupt sources.
/// The caller must restore the saved state on the same CPU in nested order.
#[inline]
pub fn save_and_disable_irqs() -> bool {
    core::cfg_select! {
        any(target_arch = "riscv64", target_arch = "loongarch64") => {
            crate::arch::current::interrupt::save_and_disable_irqs_native()
        }
        any(target_arch = "aarch64", target_arch = "x86_64") => {
            let enabled = irqs_enabled();
            disable_irqs();
            enabled
        }
    }
}
