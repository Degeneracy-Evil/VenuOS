//! An LRU policy must never implicitly destroy a potentially mapped frame.

use core::{
    marker::PhantomData,
    num::NonZeroUsize,
    ops::{Deref, DerefMut},
    sync::atomic::{AtomicUsize, Ordering},
};

use lru::LruCache;

use super::PageCache;

pub(super) struct CachedPages {
    pages: LruCache<u32, PageCache>,
    reclaim_target: NonZeroUsize,
    dirty_count: AtomicUsize,
}

impl CachedPages {
    pub(super) fn new(reclaim_target: NonZeroUsize) -> Self {
        Self {
            pages: LruCache::unbounded(),
            reclaim_target,
            dirty_count: AtomicUsize::new(0),
        }
    }

    pub(super) fn unbounded() -> Self {
        Self::new(NonZeroUsize::MAX)
    }

    pub(super) fn cap(&self) -> NonZeroUsize {
        self.reclaim_target
    }

    pub(super) fn len(&self) -> usize {
        self.pages.len()
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    pub(super) fn contains(&self, page: &u32) -> bool {
        self.pages.contains(page)
    }

    pub(super) fn peek(&self, page: &u32) -> Option<&PageCache> {
        self.pages.peek(page)
    }

    pub(super) fn get(&mut self, page: &u32) -> Option<&PageCache> {
        self.pages.get(page)
    }

    pub(super) fn get_mut(&mut self, page: &u32) -> Option<CachedPageMut<'_>> {
        self.pages
            .get_mut(page)
            .map(|page| CachedPageMut::new(page, &self.dirty_count, PhantomData))
    }

    pub(super) fn peek_mut(&mut self, page: &u32) -> Option<CachedPageMut<'_>> {
        self.pages
            .peek_mut(page)
            .map(|page| CachedPageMut::new(page, &self.dirty_count, PhantomData))
    }

    pub(super) fn demote(&mut self, number: u32) {
        self.pages.demote(&number);
    }

    pub(super) fn peek_lru(&self) -> Option<(&u32, &PageCache)> {
        self.pages.peek_lru()
    }

    pub(super) fn put(&mut self, number: u32, page: PageCache) -> Option<PageCache> {
        let dirty = usize::from(page.dirty);
        let replaced = self.pages.put(number, page);
        self.dirty_count.store(
            self.dirty_count.load(Ordering::Relaxed) + dirty
                - usize::from(replaced.as_ref().is_some_and(|page| page.dirty)),
            Ordering::Relaxed,
        );
        replaced
    }

    pub(super) fn pop(&mut self, number: &u32) -> Option<PageCache> {
        let page = self.pages.pop(number)?;
        self.dirty_count.store(
            self.dirty_count.load(Ordering::Relaxed) - usize::from(page.dirty),
            Ordering::Relaxed,
        );
        Some(page)
    }

    pub(super) fn pop_lru(&mut self) -> Option<(u32, PageCache)> {
        let (number, page) = self.pages.pop_lru()?;
        self.dirty_count.store(
            self.dirty_count.load(Ordering::Relaxed) - usize::from(page.dirty),
            Ordering::Relaxed,
        );
        Some((number, page))
    }

    pub(super) fn iter(&self) -> impl DoubleEndedIterator<Item = (&u32, &PageCache)> {
        self.pages.iter()
    }

    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = (&u32, CachedPageMut<'_>)> {
        let dirty_count = &self.dirty_count;
        // Capture the task marker too: an iterator must not move to another
        // task after yielding a guard that its original task still retains.
        let task_bound = PhantomData;
        self.pages
            .iter_mut()
            .map(move |(number, page)| (number, CachedPageMut::new(page, dirty_count, task_bound)))
    }

    pub(super) fn dirty_count(&self) -> usize {
        self.dirty_count.load(Ordering::Relaxed)
    }

    pub(super) fn set_reclaim_target(&mut self, target: NonZeroUsize) {
        // Unlike LruCache::resize, changing the target must not implicitly
        // release frames: eviction and truncate own mapping invalidation.
        self.reclaim_target = target;
    }
}

// Mutable access never escapes this guard, so all dirty transitions (including
// rollback and redirty during writeback) are accounted before releasing the
// cache index. The atomic permits shared lookup without mutating this counter.
// Like the previous Cell borrow, mutable guards remain task-bound: disjoint
// iterator guards must not perform load/store accounting on different tasks.
pub(super) struct CachedPageMut<'a> {
    page: &'a mut PageCache,
    dirty_count: &'a AtomicUsize,
    was_dirty: bool,
    _task_bound: PhantomData<*mut ()>,
}

impl<'a> CachedPageMut<'a> {
    fn new(
        page: &'a mut PageCache,
        dirty_count: &'a AtomicUsize,
        task_bound: PhantomData<*mut ()>,
    ) -> Self {
        let was_dirty = page.dirty;
        Self {
            page,
            dirty_count,
            was_dirty,
            _task_bound: task_bound,
        }
    }
}

impl Deref for CachedPageMut<'_> {
    type Target = PageCache;

    fn deref(&self) -> &Self::Target {
        self.page
    }
}

impl DerefMut for CachedPageMut<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.page
    }
}

impl Drop for CachedPageMut<'_> {
    fn drop(&mut self) {
        self.dirty_count.store(
            self.dirty_count.load(Ordering::Relaxed) + usize::from(self.page.dirty)
                - usize::from(self.was_dirty),
            Ordering::Relaxed,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::os::memory::test_support::with_test_page_provider;

    // A Send value admits both markers, so inference must fail. Checking the
    // actual guard and iterator protects the task-local load/store accounting
    // contract without relying on concurrent drops happening to overlap.
    trait AmbiguousIfSend<Marker> {}
    impl<T: ?Sized> AmbiguousIfSend<()> for T {}
    impl<T: ?Sized + Send> AmbiguousIfSend<u8> for T {}

    fn assert_task_bound<T, Marker>(_: &T)
    where
        T: ?Sized + AmbiguousIfSend<Marker>,
    {
    }

    #[test]
    fn dirty_accounting_survives_writeback_and_membership_changes() {
        with_test_page_provider(true, |_| {
            let mut pages = CachedPages::unbounded();
            for number in 0..3 {
                let mut page = PageCache::new().unwrap();
                if number != 0 {
                    page.mark_dirty();
                }
                assert!(pages.put(number, page).is_none());
            }
            assert_eq!(pages.dirty_count(), 2);

            // Repeated dirties do not add pages; failed and stale writebacks
            // cannot clear the dirty state of newer content.
            {
                let mut page = pages.get_mut(&0).unwrap();
                assert_task_bound(&page);
                page.mark_dirty();
                page.mark_dirty();
                page.begin_writeback().unwrap();
                page.finish_writeback();
            }
            assert_eq!(pages.dirty_count(), 3);
            {
                let mut page = pages.peek_mut(&0).unwrap();
                page.begin_writeback().unwrap();
                let generation = page.dirty_generation;
                page.mark_dirty();
                page.complete_writeback(generation);
                page.finish_writeback();
            }
            assert_eq!(pages.dirty_count(), 3);
            {
                let mut page = pages.get_mut(&0).unwrap();
                page.begin_writeback().unwrap();
                let generation = page.dirty_generation;
                page.complete_writeback(generation);
                page.finish_writeback();
            }
            assert_eq!(pages.dirty_count(), 2);

            // Replacement transfers ownership of a dirty entry out of the
            // index, and reinsertion must account for that state again.
            let replaced = pages.put(1, PageCache::new().unwrap()).unwrap();
            assert_eq!(pages.dirty_count(), 1);
            assert!(pages.put(3, replaced).is_none());
            assert_eq!(pages.dirty_count(), 2);
            pages.pop(&2).unwrap().retire_invalidated();
            assert_eq!(pages.dirty_count(), 1);

            // Iterators can hold disjoint guards at once and stop early.
            let mut entries = pages.iter_mut();
            assert_task_bound(&entries);
            let (_, mut first) = entries.next().unwrap();
            let (_, mut second) = entries.next().unwrap();
            first.dirty = false;
            second.dirty = false;
            drop((first, second, entries));
            assert_eq!(pages.dirty_count(), 0);
            for (_, mut page) in pages.iter_mut() {
                page.mark_dirty();
            }
            assert_eq!(pages.dirty_count(), pages.len());
            while let Some((_, page)) = pages.pop_lru() {
                page.retire_invalidated();
            }
            assert_eq!(pages.dirty_count(), 0);
        });
    }
}
