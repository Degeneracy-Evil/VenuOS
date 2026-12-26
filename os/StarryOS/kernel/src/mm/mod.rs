//! User address space management and user-space memory access.

mod access;
mod aspace;
mod io;
mod layout;
mod loader;
mod stats;
mod vm_stat;

pub use self::{access::*, aspace::*, io::*, layout::*, loader::*, stats::*, vm_stat::*};

#[cfg(feature = "uaccess-lock-regression")]
mod uaccess_lock_regression;
#[cfg(feature = "uaccess-lock-regression")]
pub(crate) use uaccess_lock_regression::*;

/// The platform RAM map can include ranges reserved for DMA. Compare
/// allocator headroom against the same pool of usable pages. Boot-time
/// regions are installed before user MM starts, so faults need no heap lock.
pub(crate) fn managed_ram_bytes() -> usize {
    static MANAGED: ax_lazyinit::LazyLock<usize> =
        ax_lazyinit::LazyLock::new(|| ax_alloc::global_allocator().managed_bytes());
    *MANAGED
}
