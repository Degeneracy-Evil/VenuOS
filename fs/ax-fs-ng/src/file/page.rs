use alloc::{boxed::Box, sync::Arc};
use core::{
    fmt,
    io::BorrowedCursor,
    ops::{Deref, DerefMut, Range},
    sync::atomic::{AtomicUsize, Ordering},
};

use axfs_ng_vfs::{VfsError, VfsResult};

use crate::os::{
    memory::{FsPage, PAGE_SIZE},
    sync::{Mutex, MutexGuard},
};

type IoObserver = fn(read: usize, dirtied: usize, cancelled: usize);
static CACHE_IO: ax_lazyinit::LazyInit<IoObserver> = ax_lazyinit::LazyInit::new();

/// Observe backing reads and first dirties. The callback cannot block.
pub fn install_cache_io(observer: IoObserver) {
    CACHE_IO.init_once(observer);
}

pub(super) fn account_io(read: usize, dirtied: usize) {
    if let Some(observer) = CACHE_IO.get() {
        observer(read, dirtied, 0);
    }
}

type Charge = Box<dyn core::any::Any + Send + Sync>;
struct ChargeProvider {
    reserve: fn(usize, bool) -> VfsResult<Option<Charge>>,
    accounted: fn() -> bool,
}
static CACHE_CHARGE: ax_lazyinit::LazyInit<ChargeProvider> = ax_lazyinit::LazyInit::new();

/// Optional host hook. The returned token is released with the last physical
/// backing reference, even when mappings survive removal from the cache.
pub fn install_cache_charge(
    reserve: fn(usize, bool) -> VfsResult<Option<Charge>>,
    accounted: fn() -> bool,
) {
    CACHE_CHARGE.init_once(ChargeProvider { reserve, accounted });
}

/// A worker cannot inherit the caller's charge context. Keep charged reads
/// synchronous and avoid denying demand I/O for lack of speculative pages.
pub(super) fn cache_accounted() -> bool {
    CACHE_CHARGE
        .get()
        .is_some_and(|provider| (provider.accounted)())
}

pub struct PageCache {
    frame: Arc<CachedPageFrame>,
    #[cfg(test)]
    dirty_drop_observer: Option<Arc<AtomicUsize>>,
    pub(super) dirty: bool,
    pub(super) dirty_generation: u64,
    writeback: WritebackState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WritebackState {
    Idle,
    Active,
    Redirtied,
}

struct CachedPageFrame {
    page: Option<FsPage>,
    _charge: Option<Charge>,
    bytes: Mutex<()>,
    // New pins and eviction eligibility are serialized by the cache-index
    // lock. A live pin may release its own count on any CPU.
    pins: AtomicUsize,
}

/// Retains initialized physical storage independently of cache membership.
///
/// This capability does not prove current EOF, file epoch, or permission to
/// publish a PTE. Private writers must copy before granting writable access.
#[derive(Clone)]
pub struct CachedPageBacking {
    frame: Arc<CachedPageFrame>,
}

/// Serializes kernel byte access to one retained allocation.
///
/// Do not retain a published page's guard across callbacks, mapping operations,
/// I/O, or faultable user access. Unpublished loading pages may hold it for I/O.
pub struct CachedPageBytes<'a> {
    frame: &'a CachedPageFrame,
    _guard: MutexGuard<'a, ()>,
}

impl PageCache {
    /// Scratch pages for buffered I/O never become cache residents.
    pub(super) fn new() -> VfsResult<Self> {
        Self::allocate(None)
    }

    pub(super) fn new_cache(in_memory: bool) -> VfsResult<Self> {
        let charge = match CACHE_CHARGE.get() {
            Some(provider) => (provider.reserve)(PAGE_SIZE, in_memory)?,
            None => None,
        };
        Self::allocate(charge)
    }

    fn allocate(charge: Option<Charge>) -> VfsResult<Self> {
        let page = crate::os::alloc_page().map_err(|err| {
            static FAILURES: AtomicUsize = AtomicUsize::new(0);
            let n = FAILURES.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            if n.is_power_of_two() {
                warn!("Failed to allocate page cache: {err:?} count={n}");
            }
            VfsError::NoMemory
        })?;
        Ok(Self {
            frame: Arc::try_new(CachedPageFrame {
                page: Some(page),
                _charge: charge,
                bytes: Mutex::new(()),
                pins: AtomicUsize::new(0),
            })
            .map_err(|_| VfsError::NoMemory)?,
            #[cfg(test)]
            dirty_drop_observer: None,
            dirty: false,
            dirty_generation: 0,
            writeback: WritebackState::Idle,
        })
    }

    #[cfg(all(test, feature = "vfs"))]
    pub(super) fn detached_for_test() -> Self {
        Self {
            frame: Arc::new(CachedPageFrame {
                page: None,
                _charge: None,
                bytes: Mutex::new(()),
                pins: AtomicUsize::new(0),
            }),
            dirty_drop_observer: None,
            dirty: false,
            dirty_generation: 0,
            writeback: WritebackState::Idle,
        }
    }

    /// Returns the physical address of this page.
    pub fn paddr(&self) -> VfsResult<usize> {
        let page = self.frame.page.as_ref().ok_or(VfsError::BadState)?;
        crate::os::virt_to_phys(page.addr()).ok_or(VfsError::BadState)
    }

    /// Marks this page as dirty so it will be flushed on eviction.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
        if self.writeback != WritebackState::Idle {
            self.writeback = WritebackState::Redirtied;
        }
        self.dirty_generation = self.dirty_generation.wrapping_add(1);
    }

    pub(super) fn under_writeback(&self) -> bool {
        self.writeback != WritebackState::Idle
    }

    pub(super) fn begin_writeback(&mut self) -> VfsResult<()> {
        if self.writeback != WritebackState::Idle {
            return Err(VfsError::ResourceBusy);
        }
        self.frame.acquire_pin()?;
        self.writeback = WritebackState::Active;
        Ok(())
    }

    pub(super) fn complete_writeback(&mut self, generation: u64) {
        if self.writeback == WritebackState::Active && self.dirty_generation == generation {
            self.dirty = false;
        }
    }

    pub(super) fn finish_writeback(&mut self) {
        debug_assert!(self.writeback != WritebackState::Idle);
        self.writeback = WritebackState::Idle;
        if !self.frame.release_pin() {
            warn!("cached page writeback pin underflow");
        }
    }

    /// Locks bytes against all retained physical backing readers.
    pub fn data(&mut self) -> CachedPageBytes<'_> {
        self.frame.lock_bytes()
    }

    pub(super) fn copy_range_to(&self, source: Range<usize>, mut dst: BorrowedCursor<'_>) {
        let bytes = self.frame.lock_bytes();
        dst.append(&bytes[source]);
    }

    pub(super) fn backing(&self) -> CachedPageBacking {
        CachedPageBacking {
            frame: self.frame.clone(),
        }
    }

    /// Reserves the indexed backing while the caller owns the cache index.
    pub(super) fn pin_backing(&self) -> VfsResult<CachedPageBacking> {
        self.frame.acquire_pin()?;
        Ok(self.backing())
    }

    pub(super) fn charge_token(&self) -> Option<&(dyn core::any::Any + Send + Sync)> {
        self.frame._charge.as_deref()
    }

    /// Tests whether an indexed frame can be detached under the cache lock.
    pub(super) fn is_pinned(&self) -> bool {
        self.frame.pins.load(Ordering::Acquire) != 0
    }

    pub(super) fn matches_backing(&self, backing: &CachedPageBacking) -> bool {
        Arc::ptr_eq(&self.frame, &backing.frame)
    }

    /// Retires a page whose cached contents were invalidated by a file-layout
    /// change rather than persisted by writeback.
    ///
    /// The caller must first retire every mapping of this frame. Consuming the
    /// owner makes it impossible to accidentally restore invalidated dirty
    /// contents to the cache after this transition.
    pub(super) fn retire_invalidated(mut self) {
        if self.dirty
            && let Some(observer) = CACHE_IO.get()
        {
            observer(0, 0, PAGE_SIZE);
        }
        self.dirty = false;
    }

    #[cfg(test)]
    pub(super) fn observe_dirty_drop(&mut self, observer: Arc<AtomicUsize>) {
        self.dirty_drop_observer = Some(observer);
    }
}

impl Drop for PageCache {
    fn drop(&mut self) {
        if self.dirty {
            #[cfg(test)]
            if let Some(observer) = &self.dirty_drop_observer {
                observer.fetch_add(1, Ordering::AcqRel);
            }
            warn!("dirty page dropped without flushing");
        }
    }
}

impl CachedPageBacking {
    pub(super) fn release_pin(&self) -> bool {
        self.frame.release_pin()
    }

    /// Copies one complete page to exclusively borrowed resident storage.
    pub fn copy_to(&self, mut destination: BorrowedCursor<'_>) -> VfsResult<()> {
        if destination.capacity() != PAGE_SIZE {
            return Err(VfsError::InvalidInput);
        }
        let _bytes = self.frame.bytes.lock();
        let source = self.frame.address() as *const u64;
        let mut snapshot = [0u8; 64];
        for start in (0..PAGE_SIZE).step_by(snapshot.len()) {
            for (index, word) in snapshot
                .as_chunks_mut::<{ size_of::<u64>() }>()
                .0
                .iter_mut()
                .enumerate()
            {
                // SAFETY: the retained allocation contains one initialized,
                // page-aligned page. These aligned word reads remain within
                // it. The byte lock excludes kernel mutations; MAP_SHARED
                // writers may still change bytes, so no Rust source reference
                // is created. Volatile access follows the mapped-memory
                // contract and does not promise an atomic page snapshot.
                let value = unsafe { source.add(start / size_of::<u64>() + index).read_volatile() };
                word.copy_from_slice(&value.to_ne_bytes());
            }
            destination.append(&snapshot);
        }
        Ok(())
    }
}

impl fmt::Debug for CachedPageBacking {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedPageBacking")
            .field("address", &self.frame.address())
            .finish_non_exhaustive()
    }
}

impl CachedPageFrame {
    fn acquire_pin(&self) -> VfsResult<()> {
        self.pins
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |pins| {
                pins.checked_add(1)
            })
            .map(|_| ())
            .map_err(|_| VfsError::ValueOverflow)
    }

    fn release_pin(&self) -> bool {
        self.pins
            .try_update(Ordering::Release, Ordering::Relaxed, |pins| {
                pins.checked_sub(1)
            })
            .is_ok()
    }

    fn address(&self) -> usize {
        self.page
            .as_ref()
            .expect("live cache backing owns its allocation")
            .addr()
    }

    fn lock_bytes(&self) -> CachedPageBytes<'_> {
        CachedPageBytes {
            frame: self,
            _guard: self.bytes.lock(),
        }
    }
}

impl Drop for CachedPageFrame {
    fn drop(&mut self) {
        if let Some(page) = self.page.take() {
            crate::os::memory::dealloc_page(page);
        }
    }
}

impl Deref for CachedPageBytes<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SAFETY: the retained FsPage owns PAGE_SIZE initialized resident bytes.
        // This guard excludes other kernel byte borrowers. User mappings use
        // the OS raw mapped-memory contract, and private backing is read-only.
        unsafe { core::slice::from_raw_parts(self.frame.address() as *const u8, PAGE_SIZE) }
    }
}

impl DerefMut for CachedPageBytes<'_> {
    fn deref_mut(&mut self) -> &mut [u8] {
        // SAFETY: the unique byte guard excludes kernel aliases across the cache
        // entry and retained backings; the allocation remains live throughout.
        unsafe { core::slice::from_raw_parts_mut(self.frame.address() as *mut u8, PAGE_SIZE) }
    }
}

impl fmt::Debug for CachedPageBytes<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

#[cfg(test)]
mod tests {
    use core::io::BorrowedBuf;

    use super::*;
    use crate::os::memory::test_support::with_test_page_provider;

    #[test]
    fn retained_backing_survives_eviction_and_releases_exactly_once() {
        with_test_page_provider(true, |provider| {
            let mut page = PageCache::new().unwrap();
            page.data().fill(0x5a);
            let backing = page.backing();
            let second = backing.clone();
            drop(page);
            assert_eq!(provider.dealloc_count(), 0);
            let mut bytes = [0; PAGE_SIZE];
            backing
                .copy_to(BorrowedBuf::from(&mut bytes[..]).unfilled())
                .unwrap();
            assert_eq!(bytes, [0x5a; PAGE_SIZE]);
            drop(backing);
            assert_eq!(provider.dealloc_count(), 0);
            drop(second);
            assert_eq!(provider.alloc_count(), 1);
            assert_eq!(provider.dealloc_count(), 1);
        });
    }

    #[test]
    fn backing_copy_checks_bounds_and_serializes_cache_writes() {
        with_test_page_provider(true, |_| {
            let mut page = PageCache::new().unwrap();
            page.data().fill(1);
            let backing = page.backing();
            let mut short = [0x44; 8];
            assert_eq!(
                backing.copy_to(BorrowedBuf::from(&mut short[..]).unfilled()),
                Err(VfsError::InvalidInput)
            );
            assert_eq!(short, [0x44; 8]);
            page.data().fill(2);
            let mut bytes = [0; PAGE_SIZE];
            backing
                .copy_to(BorrowedBuf::from(&mut bytes[..]).unfilled())
                .unwrap();
            assert_eq!(bytes, [2; PAGE_SIZE]);
            let guard = page.data();
            assert!(backing.frame.bytes.try_lock().is_none());
            drop(guard);
            assert!(backing.frame.bytes.try_lock().is_some());
        });
    }
}
