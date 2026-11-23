//! User address space management and user-space memory access.

mod access;
mod aspace;
mod io;
mod layout;
mod loader;
mod stats;
mod vm_stat;

pub use self::{access::*, aspace::*, io::*, layout::*, loader::*, stats::*, vm_stat::*};

/// Completes instruction visibility before publishing executable user bytes.
pub(crate) fn sync_user_icache() {
    #[cfg(all(target_arch = "riscv64", feature = "venuos-riscv-published-icache"))]
    ax_runtime::hal::cache::published_user::synchronize();
    #[cfg(not(all(target_arch = "riscv64", feature = "venuos-riscv-published-icache")))]
    ax_cpu::cache::flush_icache_all();
}

#[cfg(all(
    test,
    axtest,
    target_arch = "riscv64",
    feature = "venuos-riscv-published-icache"
))]
#[axtest::axtest]
fn published_user_entry_reuses_only_a_current_instruction_image() {
    use ax_runtime::hal::{cache::published_user, percpu};

    let start = ax_memory_addr::VirtAddr::from_usize(0x7600_0000);
    let mut aspace = AddrSpace::new_empty(start, ax_memory_addr::PAGE_SIZE_4K * 2).unwrap();
    let flags = ax_runtime::hal::paging::MappingFlags::READ
        | ax_runtime::hal::paging::MappingFlags::WRITE
        | ax_runtime::hal::paging::MappingFlags::EXECUTE
        | ax_runtime::hal::paging::MappingFlags::USER;
    aspace
        .map(
            start,
            ax_memory_addr::PAGE_SIZE_4K,
            flags,
            true,
            MappingOperation::new_alloc(
                start,
                ax_memory_addr::PAGE_SIZE_4K,
                "[partial-code-write]",
            ),
        )
        .unwrap();
    let _irq = ax_runtime::task::sync::IrqSaveGuard::new();
    let mut context = published_user::UserInstructionCache::new();
    // SAFETY: IRQ exclusion prevents migration for the complete pin callback;
    // no CPU-local borrow escapes into a user transition or firmware request.
    unsafe {
        percpu::with_cpu_pin(|pin| {
            assert!(context.prepare(pin), "first entry must synchronize");
            assert!(
                !context.prepare(pin),
                "unchanged entry must reuse its observation"
            );
            published_user::synchronize_local();
            assert!(
                context.prepare(pin),
                "LOCAL publication invalidates observations"
            );
            published_user::synchronize();
            assert!(
                context.prepare(pin),
                "remote publication invalidates observations"
            );
            assert!(!context.prepare(pin));
            let mut child = published_user::UserInstructionCache::new();
            assert!(
                child.prepare(pin),
                "a child cannot inherit a parent's observation"
            );
            let address = start + ax_memory_addr::PAGE_SIZE_4K - 4;
            let bytes = [0x13, 0, 0, 0, 0x67, 0x80, 0, 0];
            assert!(
                aspace.write(address, &bytes).is_err(),
                "second page is absent"
            );
            let mut actual = [0; 4];
            aspace.read(address, &mut actual).unwrap();
            assert_eq!(
                actual,
                bytes[..4],
                "the failing write changed executable bytes"
            );
            assert!(
                context.prepare(pin),
                "partial executable writes must synchronize on error"
            );
        })
    }
    .expect("test must have a valid current CPU");
}

#[cfg(feature = "uaccess-lock-regression")]
mod uaccess_lock_regression;
#[cfg(feature = "uaccess-lock-regression")]
pub(crate) use uaccess_lock_regression::*;
