/// Global allocator composing buddy (pages) + per-CPU slab (objects).
///
/// Implements [`core::alloc::GlobalAlloc`] so it can serve as `#[global_allocator]`.
/// Cross-CPU frees are lock-free via [`SlabPageHeader::remote_free`].
use core::alloc::{GlobalAlloc, Layout};
use core::{
    ptr::{self, NonNull},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use ax_sync::{RawSpinLock, RawSpinLockUnpinnedGuard};

use crate::{
    SlabPoolDeallocResult, align_up,
    buddy::{BuddyAllocator, BuddySection, ManagedSection, PageFlags, SectionInitSpec},
    error::{AllocError, AllocResult},
    interface,
    slab::{
        SlabAllocResult,
        page::{SLAB_MAGIC, SlabPageHeader},
        size_class::{SLAB_MAX_SIZE, SizeClass},
    },
};

const REGION_GRANULE: usize = 2 * 1024 * 1024;
static GLOBAL_ALLOCATOR_LIVE: AtomicBool = AtomicBool::new(false);

#[doc(hidden)]
pub fn __reset_global_allocator_singleton_for_tests() {
    GLOBAL_ALLOCATOR_LIVE.store(false, Ordering::Release);
}

/// Unified allocator: buddy page allocator + per-CPU slab caches.
pub struct GlobalAllocator<const PAGE_SIZE: usize = 0x1000> {
    buddy: RawSpinLock<BuddyAllocator<PAGE_SIZE>>,
    initialized: AtomicBool,
    cached_available_bytes: AtomicUsize,
}

// SAFETY: All mutable state is behind RawSpinLock or AtomicBool.
unsafe impl<const PAGE_SIZE: usize> Sync for GlobalAllocator<PAGE_SIZE> {}
unsafe impl<const PAGE_SIZE: usize> Send for GlobalAllocator<PAGE_SIZE> {}

impl<const PAGE_SIZE: usize> GlobalAllocator<PAGE_SIZE> {
    /// Create an uninitialised global allocator.
    pub const fn new() -> Self {
        Self {
            buddy: RawSpinLock::new(BuddyAllocator::new()),
            initialized: AtomicBool::new(false),
            cached_available_bytes: AtomicUsize::new(0),
        }
    }

    #[inline]
    fn sync_available_bytes(&self, buddy: &BuddyAllocator<PAGE_SIZE>) {
        self.cached_available_bytes.store(
            buddy
                .managed_bytes()
                .saturating_sub(buddy.allocated_bytes()),
            Ordering::Release,
        );
    }
}

impl<const PAGE_SIZE: usize> Default for GlobalAllocator<PAGE_SIZE> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const PAGE_SIZE: usize> GlobalAllocator<PAGE_SIZE> {
    #[inline]
    fn buddy(&self) -> RawSpinLockUnpinnedGuard<'_, BuddyAllocator<PAGE_SIZE>> {
        // SAFETY: this allocator intentionally preserves the legacy raw-lock
        // contract. Its OS integration serializes entry against local
        // re-entry, while the lock word excludes concurrent CPUs.
        unsafe { self.buddy.lock_raw() }
    }

    /// Initialise the allocator over the first region.
    ///
    /// # Safety
    /// - `region` must be writable and remain valid for the lifetime of this allocator.
    /// - Any bytes consumed by metadata or alignment padding become unavailable for allocation.
    pub unsafe fn init(&self, region: &mut [u8]) -> AllocResult {
        unsafe {
            if self.initialized.load(Ordering::Acquire) {
                return Err(AllocError::AlreadyInitialized);
            }
            if GLOBAL_ALLOCATOR_LIVE
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return Err(AllocError::AlreadyInitialized);
            }

            let raw_region_start = region.as_mut_ptr() as usize;
            let raw_region_size = region.len();
            let layout = match BuddySection::compute_region_layout_with_heap_align::<PAGE_SIZE>(
                raw_region_start,
                raw_region_size,
                REGION_GRANULE,
            )
            .ok_or(AllocError::InvalidParam)
            {
                Ok(layout) => layout,
                Err(err) => {
                    GLOBAL_ALLOCATOR_LIVE.store(false, Ordering::Release);
                    return Err(err);
                }
            };

            let mut buddy = self.buddy();
            buddy.reset();
            if let Err(err) = buddy.add_region_raw(SectionInitSpec {
                region_start: raw_region_start,
                region_size: raw_region_size,
                section_ptr: layout.section_start as *mut BuddySection,
                meta_ptr: layout.meta_start as *mut u8,
                meta_size: BuddyAllocator::<PAGE_SIZE>::required_meta_size(
                    layout.managed_heap_size,
                ),
                heap_start: layout.managed_heap_start,
                heap_size: layout.managed_heap_size,
            }) {
                GLOBAL_ALLOCATOR_LIVE.store(false, Ordering::Release);
                return Err(err);
            }
            self.sync_available_bytes(&buddy);
            drop(buddy);

            self.initialized.store(true, Ordering::Release);

            log::debug!(
                "GlobalAllocator: region {:#x}+{:#x}, section {:#x}, first heap {:#x}+{:#x}",
                raw_region_start,
                raw_region_size,
                layout.section_start,
                layout.managed_heap_start,
                layout.managed_heap_size,
            );

            Ok(())
        }
    }

    /// Add a new managed region after [`init`](Self::init).
    ///
    /// # Safety
    /// - `region` must be writable and remain valid for the lifetime of this allocator.
    /// - The region must not overlap any already managed region.
    pub unsafe fn add_region(&self, region: &mut [u8]) -> AllocResult {
        unsafe { self.add_region_with_heap_align(region, REGION_GRANULE) }.map(|_| ())
    }

    /// Adds a region and returns allocator-visible bytes after metadata and padding.
    /// Small fragments use page alignment; regions that can hold a 2 MiB heap
    /// use the same heap alignment as [`Self::init`] and [`Self::add_region`].
    /// Returns zero if the region cannot hold even one managed page.
    ///
    /// # Safety
    /// - `region` must be writable and remain valid for the lifetime of this allocator.
    /// - The region must not overlap any already managed region.
    pub unsafe fn add_compact_region(&self, region: &mut [u8]) -> AllocResult<usize> {
        // Buddy orders are relative to the section heap start. Large sections
        // need aligned starts to serve huge-page-aligned guest RAM allocations.
        // Keep page precision when the aligned layout cannot hold one granule.
        let heap_align = if BuddySection::compute_region_layout_with_heap_align::<PAGE_SIZE>(
            region.as_ptr() as usize,
            region.len(),
            REGION_GRANULE,
        )
        .is_some_and(|layout| layout.managed_heap_size >= REGION_GRANULE)
        {
            REGION_GRANULE
        } else {
            PAGE_SIZE
        };
        // SAFETY: the caller retains the same writable, disjoint region for
        // the allocator lifetime; layout selection does not publish ownership.
        unsafe { self.add_region_with_heap_align(region, heap_align) }
    }

    /// # Safety
    /// `region` must remain writable and disjoint from managed regions for the
    /// allocator lifetime.
    unsafe fn add_region_with_heap_align(
        &self,
        region: &mut [u8],
        heap_align: usize,
    ) -> AllocResult<usize> {
        if !self.initialized.load(Ordering::Acquire) {
            return Err(AllocError::NotInitialized);
        }
        let region_start = region.as_mut_ptr() as usize;
        let region_size = region.len();
        let Some(layout) = BuddySection::compute_region_layout_with_heap_align::<PAGE_SIZE>(
            region_start,
            region_size,
            heap_align,
        ) else {
            log::info!(
                "GlobalAllocator: skip region {:#x}+{:#x}, no allocator-visible memory after {} \
                 alignment",
                region_start,
                region_size,
                heap_align,
            );
            return Ok(0);
        };
        // SAFETY: the caller provides a disjoint, lifetime-stable writable
        // region, and the computed metadata and heap spans are contained in it.
        unsafe {
            let mut buddy = self.buddy();
            buddy.add_region_raw(SectionInitSpec {
                region_start,
                region_size,
                section_ptr: layout.section_start as *mut BuddySection,
                meta_ptr: layout.meta_start as *mut u8,
                meta_size: BuddyAllocator::<PAGE_SIZE>::required_meta_size(
                    layout.managed_heap_size,
                ),
                heap_start: layout.managed_heap_start,
                heap_size: layout.managed_heap_size,
            })?;
            self.sync_available_bytes(&buddy);
        }
        Ok(layout.managed_heap_size)
    }

    /// Number of managed sections.
    pub fn managed_section_count(&self) -> usize {
        self.buddy().section_count()
    }

    /// Read-only summary for a managed section.
    pub fn managed_section(&self, index: usize) -> Option<ManagedSection> {
        self.buddy().section(index)
    }

    /// Total managed heap bytes across all sections.
    ///
    /// This excludes region-prefix metadata such as `BuddySection` and `PageMeta[]`.
    pub fn managed_bytes(&self) -> usize {
        self.buddy().managed_bytes()
    }

    /// Allocated backend bytes across all sections.
    ///
    /// This is page-level occupancy, not the exact sum of requested layout sizes.
    pub fn allocated_bytes(&self) -> usize {
        self.buddy().allocated_bytes()
    }

    /// Available backend bytes, read lock-free from the buddy-maintained cache.
    #[inline]
    pub fn available_bytes(&self) -> usize {
        self.cached_available_bytes.load(Ordering::Relaxed)
    }

    /// Allocate contiguous pages. Returns the virtual start address.
    pub fn alloc_pages(&self, count: usize, align: usize) -> AllocResult<usize> {
        self.alloc_pages_with_reserve(count, align, 0)
    }

    /// Keep at least `reserve` pages free for callers that can make forward
    /// progress under pressure. Check the actual buddy order under the same
    /// lock as allocation so concurrent faults cannot consume the reserve.
    pub fn alloc_pages_with_reserve(
        &self,
        count: usize,
        align: usize,
        reserve: usize,
    ) -> AllocResult<usize> {
        let mut buddy = self.buddy();
        if reserve != 0 {
            let pages = count
                .checked_next_power_of_two()
                .ok_or(AllocError::InvalidParam)?;
            if pages > (self.available_bytes() / PAGE_SIZE).saturating_sub(reserve) {
                return Err(AllocError::NoMemory);
            }
        }
        let addr = buddy.alloc_pages(count, align)?;
        self.sync_available_bytes(&buddy);
        Ok(addr)
    }

    /// Free pages previously obtained via [`alloc_pages`](Self::alloc_pages).
    pub fn dealloc_pages(&self, addr: usize, count: usize) {
        let mut buddy = self.buddy();
        buddy.dealloc_pages(addr, count);
        self.sync_available_bytes(&buddy);
    }

    /// Allocate pages with physical address below 4 GiB.
    pub fn alloc_pages_lowmem(&self, count: usize, align: usize) -> AllocResult<usize> {
        let mut buddy = self.buddy();
        let addr = buddy.alloc_pages_lowmem(count, align)?;
        self.sync_available_bytes(&buddy);
        Ok(addr)
    }

    /// Allocate memory for `layout`. Returns a pointer on success.
    pub fn alloc(&self, layout: Layout) -> AllocResult<NonNull<u8>> {
        // SAFETY: this is the platform's installed slab pool.
        unsafe {
            self.alloc_with_slab(layout, |refill| {
                let pool = interface::slab_pool();
                if let Some((class, base, bytes)) = refill {
                    pool.add_slab(class, base, bytes);
                }
                pool.alloc(layout)
            })
        }
    }

    /// Allocate with a caller-locked slab, including a possible refill.
    ///
    /// # Safety
    /// The callback must use this allocator's slab pool for `layout`, adopt
    /// any supplied refill exactly once and return only valid slab objects.
    #[inline]
    pub unsafe fn alloc_with_slab(
        &self,
        layout: Layout,
        mut alloc: impl FnMut(Option<(SizeClass, usize, usize)>) -> AllocResult<SlabAllocResult>,
    ) -> AllocResult<NonNull<u8>> {
        if !self.initialized.load(Ordering::Acquire) {
            return Err(AllocError::NotInitialized);
        }
        if !self.is_slab_eligible(&layout) {
            return self.large_alloc(layout);
        }
        match alloc(None)? {
            SlabAllocResult::Allocated(ptr) => Ok(ptr),
            SlabAllocResult::NeedsSlab { size_class, pages } => {
                let bytes = pages * PAGE_SIZE;
                let addr = {
                    let mut buddy = self.buddy();
                    let addr = buddy.alloc_pages(pages, bytes)?;
                    unsafe { buddy.set_page_flags(addr, PageFlags::Slab)? };
                    self.sync_available_bytes(&buddy);
                    addr
                };
                match alloc(Some((size_class, addr, bytes)))? {
                    SlabAllocResult::Allocated(ptr) => Ok(ptr),
                    SlabAllocResult::NeedsSlab { .. } => Err(AllocError::NoMemory),
                }
            }
        }
    }

    /// Deallocate memory previously returned by [`alloc`](Self::alloc).
    ///
    /// # Safety
    /// `ptr` must have been returned by a prior `alloc` with the same `layout`.
    pub unsafe fn dealloc(&self, ptr: NonNull<u8>, layout: Layout) {
        unsafe {
            self.dealloc_with_slab(ptr, layout, |owner| {
                interface::slab_pool().dealloc(ptr, layout, owner)
            });
        }
    }

    /// Deallocate with a caller-locked slab pool.
    ///
    /// # Safety
    /// The pointer and layout must match a live allocation. The callback
    /// must release that object on its owner or remote queue and may only
    /// return a slab to the buddy when the entire slab is free.
    #[inline]
    pub unsafe fn dealloc_with_slab(
        &self,
        ptr: NonNull<u8>,
        layout: Layout,
        dealloc: impl FnOnce(usize) -> SlabPoolDeallocResult,
    ) {
        if !self.is_slab_eligible(&layout) {
            unsafe { self.large_dealloc(ptr, layout) };
            return;
        }
        let sc = SizeClass::from_layout(layout).expect("layout exceeds slab");
        let slab_bytes = sc.slab_pages(PAGE_SIZE) * PAGE_SIZE;
        let base =
            SlabPageHeader::base_from_obj_addr::<PAGE_SIZE>(ptr.as_ptr() as usize, slab_bytes);
        let hdr = unsafe { &*(base as *const SlabPageHeader) };
        debug_assert_eq!(hdr.magic, SLAB_MAGIC);
        if let SlabPoolDeallocResult::FreeSlab { base, pages } = dealloc(hdr.owner_cpu as usize) {
            let mut buddy = self.buddy();
            buddy.dealloc_pages(base, pages);
            self.sync_available_bytes(&buddy);
        }
    }

    #[inline]
    fn is_slab_eligible(&self, layout: &Layout) -> bool {
        layout.size() <= SLAB_MAX_SIZE && layout.align() <= SLAB_MAX_SIZE
    }

    fn large_alloc(&self, layout: Layout) -> AllocResult<NonNull<u8>> {
        let pages = align_up(layout.size(), PAGE_SIZE) / PAGE_SIZE;
        let align = layout.align().max(PAGE_SIZE);
        let addr = self.alloc_pages(pages, align)?;
        Ok(unsafe { NonNull::new_unchecked(addr as *mut u8) })
    }

    unsafe fn large_dealloc(&self, ptr: NonNull<u8>, layout: Layout) {
        let pages = align_up(layout.size(), PAGE_SIZE) / PAGE_SIZE;
        self.dealloc_pages(ptr.as_ptr() as usize, pages);
    }
}

impl<const PAGE_SIZE: usize> Drop for GlobalAllocator<PAGE_SIZE> {
    fn drop(&mut self) {
        if self.initialized.swap(false, Ordering::AcqRel) {
            GLOBAL_ALLOCATOR_LIVE.store(false, Ordering::Release);
        }
    }
}

unsafe impl<const PAGE_SIZE: usize> GlobalAlloc for GlobalAllocator<PAGE_SIZE> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match self.alloc(layout) {
            Ok(ptr) => ptr.as_ptr(),
            Err(_) => ptr::null_mut(),
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe {
            if let Some(nn) = NonNull::new(ptr) {
                self.dealloc(nn, layout);
            }
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        unsafe {
            let new_layout = match Layout::from_size_align(new_size, layout.align()) {
                Ok(l) => l,
                Err(_) => return ptr::null_mut(),
            };

            let new_ptr = <Self as GlobalAlloc>::alloc(self, new_layout);
            if !new_ptr.is_null() {
                let copy_size = layout.size().min(new_size);
                ptr::copy_nonoverlapping(ptr, new_ptr, copy_size);
                <Self as GlobalAlloc>::dealloc(self, ptr, layout);
            }
            new_ptr
        }
    }
}
