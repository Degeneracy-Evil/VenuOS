//! Model contention between a direct SlabTrait caller and the allocator.
//! Only the two test threads instrument their lock acquisitions.
extern crate std;

use core::{cell::Cell, panic::Location, sync::atomic::AtomicBool};

use ax_sync::interface::{AcquireResult, ContextState, LockMetadata};

use super::*;

std::thread_local! {
    static OBSERVE: Cell<bool> = const { Cell::new(false) };
}
static GATE_ADDRESS: AtomicUsize = AtomicUsize::new(0);
static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);

struct HostSpinOps;

#[ax_crate_interface::impl_interface]
impl ax_sync::interface::SpinOps for HostSpinOps {
    fn acquire(
        locked: &AtomicBool,
        _metadata: &LockMetadata,
        lock_addr: usize,
        _context: u8,
        _subclass: u32,
        _caller: &'static Location<'static>,
    ) -> ContextState {
        if OBSERVE.with(|observe| observe.get()) {
            assert!(
                ATTEMPTS.fetch_add(1, Ordering::SeqCst) < 2,
                "nested heap lock"
            );
            let prior = GATE_ADDRESS
                .compare_exchange(0, lock_addr, Ordering::SeqCst, Ordering::SeqCst)
                .unwrap_or_else(|old| old);
            assert!(prior == 0 || prior == lock_addr);
        }
        while locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        ContextState::new(0, 0)
    }

    fn try_acquire(
        locked: &AtomicBool,
        _metadata: &LockMetadata,
        _lock_addr: usize,
        _context: u8,
        _subclass: u32,
        _caller: &'static Location<'static>,
    ) -> AcquireResult {
        let acquired = locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok();
        AcquireResult::new(acquired, ContextState::new(0, 0))
    }

    fn release(locked: &AtomicBool, _lock_addr: usize, _context: u8, _state: ContextState) {
        locked.store(false, Ordering::Release);
    }

    fn force_release(locked: &AtomicBool, _lock_addr: usize, _context: u8) {
        locked.store(false, Ordering::Release);
    }

    fn is_locked(locked: &AtomicBool) -> bool {
        locked.load(Ordering::Acquire)
    }
}

#[test]
fn direct_and_internal_alloc_use_the_same_gate() {
    let mut slab = PercpuSlab::<4096>::new_uninit();
    slab.init_during_cpu_bringup(0);
    let layout = Layout::new::<usize>();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        OBSERVE.with(|observe| observe.set(true));
        let mut guard = heap::lock();
        scope.spawn(|| {
            OBSERVE.with(|observe| observe.set(true));
            let public: &dyn SlabTrait = &slab;
            assert!(matches!(
                public.alloc(layout),
                Ok(SlabAllocResult::NeedsSlab { .. })
            ));
            done.store(true, Ordering::Release);
        });
        let start = std::time::Instant::now();
        while ATTEMPTS.load(Ordering::SeqCst) < 2 {
            assert!(!done.load(Ordering::Acquire));
            assert!(start.elapsed().as_secs() < 10);
            std::thread::yield_now();
        }
        assert!(!done.load(Ordering::Acquire));
        assert!(matches!(
            slab.locked(&mut guard)
                .alloc_hinted(layout, Some(&slab.remote_hint)),
            Ok(SlabAllocResult::NeedsSlab { .. })
        ));
        drop(guard);
        OBSERVE.with(|observe| observe.set(false));
    });
    assert!(done.load(Ordering::Acquire));
    assert_eq!(ATTEMPTS.load(Ordering::SeqCst), 2);
}
