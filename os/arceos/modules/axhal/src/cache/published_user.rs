//! RISC-V executable publication and task-owned user-return observations.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::percpu::CpuPin;

// Release follows instruction synchronization, not merely the data writes.
// Saturation permanently disables reuse rather than aliasing an old generation.
static GENERATION: AtomicU64 = AtomicU64::new(1);
static RFENCE_AVAILABLE: AtomicBool = AtomicBool::new(false);

fn advance_generation() {
    let _ = GENERATION.try_update(Ordering::Release, Ordering::Relaxed, |generation| {
        generation.checked_add(1)
    });
}

/// Synchronizes modified instruction bytes on every firmware-available hart.
///
/// This must complete before publishing an executable PTE or resuming a task
/// whose instructions were modified by the kernel. Firmware services run in
/// M-mode and do not depend on delivery of an S-mode software interrupt.
///
/// # Panics
///
/// Panics before publication if SBI RFENCE is absent or the firmware rejects
/// synchronization. This optional policy requires a functioning RFENCE backend.
pub fn synchronize() {
    if !RFENCE_AVAILABLE.load(Ordering::Acquire) {
        assert!(
            sbi_rt::probe_extension(sbi_rt::Fence).is_available(),
            "published user instructions require SBI RFENCE"
        );
        RFENCE_AVAILABLE.store(true, Ordering::Release);
    }
    // SAFETY: this instruction only orders the caller's prior RAM stores
    // before the firmware's remote-fence notification, as required by RISC-V.
    unsafe { core::arch::asm!("fence w, o", options(nostack)) };
    ax_cpu::cache::flush_icache_all();
    let result = sbi_rt::remote_fence_i(sbi_rt::HartMask::all());
    assert!(
        result.is_ok(),
        "SBI instruction synchronization failed: {result:?}"
    );
    advance_generation();
}

/// Synchronizes this hart and invalidates saved user-return observations.
///
/// This implements the LOCAL syscall scope. Other running threads remain
/// responsible for their own user-space code publication protocol; task
/// migration always forces a fresh synchronization on the destination hart.
pub fn synchronize_local() {
    ax_cpu::cache::flush_icache_all();
    advance_generation();
}

/// The last synchronized CPU and publication generation of one user context.
///
/// This is derived state owned by the runtime's task-bound register wrapper,
/// not a second current-CPU registry. It must not be copied to a cloned task.
#[derive(Debug, Default)]
pub struct UserInstructionCache {
    observed: u64,
    cpu: Option<usize>,
}

impl UserInstructionCache {
    /// Creates an observation requiring synchronization on its first entry.
    pub const fn new() -> Self {
        Self {
            observed: 0,
            cpu: None,
        }
    }

    /// Synchronizes if publication or migration invalidated this observation.
    ///
    /// The runtime calls this in its final IRQ-off user-entry boundary and
    /// releases the CPU pin before restoring user registers. The return value
    /// reports whether a local instruction synchronization was performed.
    #[must_use]
    pub fn prepare(&mut self, pin: &CpuPin<'_>) -> bool {
        let cpu = pin.area().cpu_index().as_usize();
        let generation = GENERATION.load(Ordering::Acquire);
        if self.cpu == Some(cpu) && self.observed == generation && generation != u64::MAX {
            return false;
        }
        ax_cpu::cache::flush_icache_all();
        self.cpu = Some(cpu);
        self.observed = generation;
        true
    }
}
