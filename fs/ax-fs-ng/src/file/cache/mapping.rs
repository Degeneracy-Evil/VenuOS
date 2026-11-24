//! Physical lifetime and permission to publish a file mapping are distinct.

use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use axfs_ng_vfs::{VfsError, VfsResult};

use super::{CachedFile, CachedPageBacking, CachedPagePin, CachedReadNeighbours, PAGE_SIZE};

impl CachedFile {
    /// Loads and transiently pins an initialized, complete file page.
    ///
    /// Partial EOF pages return None and use the consumer's bounded copy path.
    /// A concurrent cache/layout update returns ResourceBusy for MM to retry.
    /// Publication must revalidate the backing with with_current_read_backing.
    pub fn pin_read_page(&self, number: u32) -> VfsResult<Option<CachedPagePin>> {
        self.pin_read_page_window(number, 0, 0)
            .map(|(page, _)| page)
    }

    /// Best-effort read-ahead for a cold, complete mapped read page.
    ///
    /// `number` is the file-page index; `slot` locates it in `wanted`.
    /// The requested 64-page mask is bounded to the aligned 8-page window containing
    /// `slot`. Memory-backed, resident or partial EOF demands skip prefetch. This uses
    /// speculative fill admission; consumers must ignore its errors and use
    /// `pin_read_page_window` to determine the demanded page's actual result.
    /// Call outside MM metadata locks and only when VMA advice allows I/O.
    pub fn prefetch_mapped_read_window(&self, number: u32, slot: u8, wanted: u64) -> VfsResult<()> {
        if u32::from(slot) >= u64::BITS {
            return Err(VfsError::InvalidInput);
        }
        let demand = 1_u64 << slot;
        let first_slot = u32::from(slot) / u8::BITS * u8::BITS;
        let selected = (wanted | demand) & (u64::from(u8::MAX) << first_slot);
        if selected == demand {
            return Ok(());
        }
        {
            let cache = self.shared.page_cache.read();
            if self.in_memory
                || self.shared.updating.load(Ordering::Acquire)
                || self
                    .shared
                    .mapping_update_in_progress
                    .load(Ordering::Acquire)
                || (u64::from(number) + 1) * PAGE_SIZE as u64 > self.shared.len()
                || cache.peek(&number).is_some()
            {
                return Ok(());
            }
        }
        let first = selected.trailing_zeros() as u8;
        let last = (u64::BITS - 1 - selected.leading_zeros()) as u8;
        let before = u32::from(slot - first).min(number);
        let after = u32::from(last - slot);
        self.prefetch_page_window(number - before, (before + 1 + after) as usize)
            .map(|_| ())
    }

    /// Pins the demanded page and ready neighbours in one index critical section.
    ///
    /// `slot` is the demanded page's position in a 64-page window. `wanted`
    /// selects optional neighbours. Returned signed offsets are relative to
    /// `number`. Only the demanded page can initiate I/O. Optional pages must
    /// already be resident and complete, and allocation failure disables them.
    pub fn pin_read_page_window(
        &self,
        number: u32,
        slot: u8,
        wanted: u64,
    ) -> VfsResult<(Option<CachedPagePin>, CachedReadNeighbours)> {
        if u32::from(slot) >= u64::BITS {
            return Err(VfsError::InvalidInput);
        }
        let mut neighbours = Vec::new();
        let wanted = if neighbours.try_reserve(wanted.count_ones() as usize).is_ok() {
            wanted & !(1 << slot)
        } else {
            0
        };
        let start = u64::from(number) * PAGE_SIZE as u64;
        let end = start + PAGE_SIZE as u64;
        let file = self.inner.entry().as_file()?;
        let window = self.readahead.lock().plan(start, end).window_pages;
        loop {
            let pin = {
                let cache = self.shared.page_cache.read();
                if self.shared.updating.load(Ordering::Acquire)
                    || self
                        .shared
                        .mapping_update_in_progress
                        .load(Ordering::Acquire)
                {
                    return Err(VfsError::ResourceBusy);
                }
                if end > self.shared.len() {
                    return Ok((None, neighbours));
                }
                match cache.peek(&number) {
                    Some(page) => {
                        let pin = CachedPagePin::new(&self.shared, number, page)?;
                        if wanted != 0 {
                            for bit in 0..u64::BITS as u8 {
                                let offset = bit as i8 - slot as i8;
                                if wanted & (1 << bit) == 0 {
                                    continue;
                                }
                                let Some(neighbour) = number.checked_add_signed(i32::from(offset))
                                else {
                                    continue;
                                };
                                if (u64::from(neighbour) + 1) * PAGE_SIZE as u64 > self.shared.len()
                                {
                                    continue;
                                }
                                if let Some(page) = cache.peek(&neighbour)
                                    && let Ok(pin) =
                                        CachedPagePin::new(&self.shared, neighbour, page)
                                {
                                    neighbours.push((offset, pin));
                                }
                            }
                        }
                        Some(pin)
                    }
                    None => None,
                }
            };
            if let Some(pin) = pin {
                // Page bookkeeping and the cache lock must finish before speculative I/O.
                self.prefetch_after_read(number);
                return Ok((Some(pin), neighbours));
            }
            self.populate_page_window(file, number, window)?;
        }
    }

    /// Applies a mapping mutation only while backing and epoch are current.
    ///
    /// The caller already owns MM metadata. Shared index access excludes
    /// cache mutations while allowing other read publications. `publish` must
    /// not allocate, enter cached I/O, invoke callbacks, acquire MM metadata,
    /// or access faultable memory. The operation grants
    /// no writable alias; the mapping retains physical backing through TLB
    /// retirement. None leaves the callback unexecuted and requests retry.
    pub fn with_current_read_backing<T, E>(
        &self,
        number: u32,
        epoch: u64,
        backing: &CachedPageBacking,
        publish: impl FnOnce() -> Result<T, E>,
    ) -> Result<Option<T>, E> {
        self.with_read_backing_impl(
            number,
            epoch,
            backing,
            publish,
            #[cfg(feature = "venuos-fault-metrics")]
            None,
        )
    }

    /// Publishes at most 64 complete, resident read pages under one shared guard.
    ///
    /// Page numbers must be strictly increasing. Every backing, the shared
    /// layout epoch and EOF are validated before `publish` runs once. Empty,
    /// oversized or stale batches return None without invoking the callback.
    /// The callback obeys the same exclusion contract as
    /// [`Self::with_current_read_backing`]; provider completion stays outside it.
    pub fn with_current_read_backings<T, E>(
        &self,
        epoch: u64,
        pages: &[(u32, &CachedPageBacking)],
        publish: impl FnOnce() -> Result<T, E>,
    ) -> Result<Option<T>, E> {
        if pages.is_empty() || pages.len() > u64::BITS as usize {
            return Ok(None);
        }
        #[cfg(feature = "venuos-fault-metrics")]
        let cache = self.shared.page_cache.read_for_publication(&self.inner);
        #[cfg(not(feature = "venuos-fault-metrics"))]
        let cache = self.shared.page_cache.read();
        if self.shared.updating.load(Ordering::Acquire)
            || self
                .shared
                .mapping_update_in_progress
                .load(Ordering::Acquire)
            || self.mapping_epoch() != epoch
        {
            return Ok(None);
        }
        let mut previous = None;
        for &(number, backing) in pages {
            if previous.is_some_and(|previous| number <= previous)
                || (u64::from(number) + 1) * PAGE_SIZE as u64 > self.shared.len()
                || !cache
                    .peek(&number)
                    .is_some_and(|page| page.matches_backing(backing))
            {
                return Ok(None);
            }
            previous = Some(number);
        }
        publish().map(Some)
    }

    /// Observes cached neighbours under the existing publication lock.
    /// Records only a successful callback and releases cache exclusion first.
    #[cfg(feature = "venuos-fault-metrics")]
    pub fn with_observed_read_backing<T, E>(
        &self,
        number: u32,
        epoch: u64,
        backing: &CachedPageBacking,
        publish: impl FnOnce() -> Result<T, E>,
        observation: venuos_fault_metrics::around::FaultAround,
    ) -> Result<Option<T>, E> {
        self.with_read_backing_impl(number, epoch, backing, publish, Some(observation))
    }

    fn with_read_backing_impl<T, E>(
        &self,
        number: u32,
        epoch: u64,
        backing: &CachedPageBacking,
        publish: impl FnOnce() -> Result<T, E>,
        #[cfg(feature = "venuos-fault-metrics")] observation: Option<
            venuos_fault_metrics::around::FaultAround,
        >,
    ) -> Result<Option<T>, E> {
        #[cfg(feature = "venuos-fault-metrics")]
        let observation = observation.filter(|_| {
            let (device, inode, _) = venuos_fault_metrics::handoff::target_identity();
            device == self.inner.mountpoint().device() && inode == self.inner.inode()
        });
        #[cfg(feature = "venuos-fault-metrics")]
        let mut cached = 0_u16;
        let publish_current = |cache: &super::CachedPages| {
            let end = (u64::from(number) + 1) * PAGE_SIZE as u64;
            if self.shared.updating.load(Ordering::Acquire)
                || self
                    .shared
                    .mapping_update_in_progress
                    .load(Ordering::Acquire)
                || self.mapping_epoch() != epoch
                || end > self.shared.len()
                || !cache
                    .peek(&number)
                    .is_some_and(|page| page.matches_backing(backing))
            {
                return Ok(None);
            }
            #[cfg(feature = "venuos-fault-metrics")]
            if let Some(observation) = &observation {
                for bit in 0..venuos_fault_metrics::around::WINDOW_PAGES as u32 {
                    if observation.missing() & (1 << bit) == 0 {
                        continue;
                    }
                    let neighbour = number
                        .checked_add(bit)
                        .and_then(|n| n.checked_sub(observation.slot()));
                    if neighbour.is_some_and(|n| {
                        (u64::from(n) + 1) * PAGE_SIZE as u64 <= self.shared.len()
                            && cache.peek(&n).is_some_and(|page| page.paddr().is_ok())
                    }) {
                        cached |= 1 << bit;
                    }
                }
            }
            publish().map(Some)
        };
        #[cfg(feature = "venuos-fault-metrics")]
        {
            let result = publish_current(&self.shared.page_cache.read_for_publication(&self.inner));
            if matches!(&result, Ok(Some(_)))
                && let Some(observation) = observation
            {
                observation.finish(number, cached);
            }
            result
        }
        #[cfg(not(feature = "venuos-fault-metrics"))]
        publish_current(&self.shared.page_cache.read())
    }
}
