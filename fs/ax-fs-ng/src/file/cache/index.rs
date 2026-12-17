//! Shared cache lookup and publication; membership changes remain exclusive.

use alloc::sync::Arc;
use core::{
    cell::UnsafeCell,
    marker::PhantomData,
    ops::{Deref, DerefMut},
    sync::atomic::{AtomicUsize, Ordering},
};

use super::CachedPages;
use crate::os::{
    BlockNotification, runtime_ops,
    sync::{Mutex, MutexGuard, RawSpinLock},
};

const WRITER: usize = 1 << (usize::BITS - 1);

pub(super) struct CacheIndex {
    state: AtomicUsize,
    writers: Mutex<()>,
    drained: RawSpinLock<Option<Arc<dyn BlockNotification>>>,
    pages: UnsafeCell<CachedPages>,
}

pub(super) struct CacheReadGuard<'a> {
    index: &'a CacheIndex,
    _task_bound: PhantomData<*mut ()>,
}

pub(super) struct CacheWriteGuard<'a> {
    index: &'a CacheIndex,
    _writer: MutexGuard<'a, ()>,
}

// SAFETY: CachedPages and its PageCache entries are Send + Sync. Shared
// access never mutates the LRU or dirty state; frame pins and byte access use
// their own atomics/locks. The writer bit excludes new readers, and every
// counted reader must release before a mutable reference can be created.
// All guards borrow the index, preventing destruction during access.
unsafe impl Sync for CacheIndex {}

impl CacheIndex {
    pub(super) fn new(pages: CachedPages) -> Self {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<CachedPages>();
        Self {
            state: AtomicUsize::new(0),
            writers: Mutex::new(()),
            drained: RawSpinLock::new(None),
            pages: UnsafeCell::new(pages),
        }
    }

    pub(super) fn read(&self) -> CacheReadGuard<'_> {
        loop {
            if self
                .state
                .try_update(Ordering::Acquire, Ordering::Relaxed, |state| {
                    if state & WRITER != 0 {
                        None
                    } else {
                        assert!(state < WRITER - 1, "cache reader count exhausted");
                        Some(state + 1)
                    }
                })
                .is_ok()
            {
                return CacheReadGuard {
                    index: self,
                    _task_bound: PhantomData,
                };
            }
            // The writer owns the gate until publication. Readers never hold
            // it while looking up pages, copying bytes or publishing PTEs.
            drop(self.writers.lock());
        }
    }

    pub(super) fn lock(&self) -> CacheWriteGuard<'_> {
        let writer = self.writers.lock();
        self.state.fetch_or(WRITER, Ordering::AcqRel);
        // Construct the release owner before waiting, so unwinding also clears
        // the reservation without losing any still-active reader counts.
        let guard = CacheWriteGuard {
            index: self,
            _writer: writer,
        };
        while self.state.load(Ordering::Acquire) != WRITER {
            let runtime = runtime_ops().expect("concurrent cache access requires its runtime");
            assert!(
                runtime.can_block(),
                "cache writers require sleepable context"
            );
            let notification = runtime.notification();
            let mut drained = self.drained.lock_irqsave();
            // Recheck while excluding the last reader's wake publication.
            if self.state.load(Ordering::Acquire) == WRITER {
                break;
            }
            *drained = Some(Arc::clone(&notification));
            drop(drained);
            notification.wait();
        }
        guard
    }

    #[cfg(any(feature = "vfs", test))]
    pub(super) fn try_lock(&self) -> Option<CacheWriteGuard<'_>> {
        let writer = self.writers.try_lock()?;
        self.state
            .compare_exchange(0, WRITER, Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        Some(CacheWriteGuard {
            index: self,
            _writer: writer,
        })
    }

    #[cfg(feature = "venuos-fault-metrics")]
    pub(super) fn diagnostic_generation(&self) -> u64 {
        self.writers.diagnostic_generation()
    }
}

impl Deref for CacheReadGuard<'_> {
    type Target = CachedPages;

    fn deref(&self) -> &CachedPages {
        // SAFETY: this guard retains a counted reader. No writer can access
        // pages until every reader has released; the borrow cannot outlive us.
        unsafe { &*self.index.pages.get() }
    }
}

impl Drop for CacheReadGuard<'_> {
    fn drop(&mut self) {
        // Release orders protected reads before the writer's Acquire zero
        // observation. The count itself is the sole reader ownership state.
        let previous = self.index.state.fetch_sub(1, Ordering::Release);
        debug_assert!(previous & !WRITER != 0);
        if previous == WRITER + 1 {
            let notification = self.index.drained.lock_irqsave().take();
            if let Some(notification) = notification {
                notification.notify();
            }
        }
    }
}

impl Deref for CacheWriteGuard<'_> {
    type Target = CachedPages;

    fn deref(&self) -> &CachedPages {
        // SAFETY: acquisition returned only after reserving the writer bit and
        // observing all readers release. The PI gate excludes other writers.
        unsafe { &*self.index.pages.get() }
    }
}

impl DerefMut for CacheWriteGuard<'_> {
    fn deref_mut(&mut self) -> &mut CachedPages {
        // SAFETY: the gate and writer bit provide exclusive access for this
        // entire guard lifetime; &mut self excludes aliases through this guard.
        unsafe { &mut *self.index.pages.get() }
    }
}

impl Drop for CacheWriteGuard<'_> {
    fn drop(&mut self) {
        // Publish mutations before releasing the PI gate. Keeping the count
        // also makes unwinding during reader drain safe for existing readers.
        let notification = self.index.drained.lock_irqsave().take();
        self.index.state.fetch_and(!WRITER, Ordering::Release);
        drop(notification);
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, thread, time::Duration};

    use super::*;

    #[test]
    fn a_reserved_writer_drains_readers_and_excludes_later_readers() {
        crate::os::task::install_test_runtime_ops();
        let index = CacheIndex::new(CachedPages::unbounded());
        let first = index.read();
        let second = index.read();
        assert!(index.try_lock().is_none());
        thread::scope(|scope| {
            let (reserved_tx, reserved_rx) = mpsc::channel();
            let (written_tx, written_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let writer_index = &index;
            let writer = scope.spawn(move || {
                let mut pages = writer_index.lock();
                pages.set_reclaim_target(core::num::NonZeroUsize::new(42).unwrap());
                written_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            });
            // Observe the real writer reservation, without guessing when the
            // host thread happens to run or using a timing sleep.
            let observer_index = &index;
            scope.spawn(move || {
                while observer_index.state.load(Ordering::Acquire) & WRITER == 0 {
                    thread::yield_now();
                }
                reserved_tx.send(()).unwrap();
            });
            reserved_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(written_rx.try_recv().is_err());
            drop(first);
            assert!(written_rx.try_recv().is_err());
            let (read_tx, read_rx) = mpsc::channel();
            let reader_index = &index;
            let reader = scope.spawn(move || {
                let pages = reader_index.read();
                read_tx.send(pages.cap().get()).unwrap();
            });
            drop(second);
            written_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(read_rx.try_recv().is_err());
            release_tx.send(()).unwrap();
            writer.join().unwrap();
            assert_eq!(read_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 42);
            reader.join().unwrap();
        });
        assert!(index.try_lock().is_some());
    }
}
