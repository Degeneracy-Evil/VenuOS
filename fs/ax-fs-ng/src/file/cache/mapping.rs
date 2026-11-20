//! Physical lifetime and permission to publish a file mapping are distinct.

use core::sync::atomic::Ordering;

use axfs_ng_vfs::{VfsError, VfsResult};

use super::{CachedFile, CachedPageBacking, CachedPagePin, PAGE_SIZE};

impl CachedFile {
    /// Loads and transiently pins an initialized, complete file page.
    ///
    /// Partial EOF pages return None and use the consumer's bounded copy path.
    /// A concurrent cache/layout update returns ResourceBusy for MM to retry.
    /// Publication must revalidate the backing with with_current_read_backing.
    pub fn pin_read_page(&self, number: u32) -> VfsResult<Option<CachedPagePin>> {
        let start = u64::from(number) * PAGE_SIZE as u64;
        let end = start + PAGE_SIZE as u64;
        let file = self.inner.entry().as_file()?;
        let window = self.readahead.lock().plan(start, end).window_pages;
        loop {
            let pin = {
                let mut cache = self.shared.page_cache.lock();
                if self.shared.updating.load(Ordering::Acquire)
                    || self
                        .shared
                        .mapping_update_in_progress
                        .load(Ordering::Acquire)
                {
                    return Err(VfsError::ResourceBusy);
                }
                if end > self.shared.len() {
                    return Ok(None);
                }
                match cache.get(&number) {
                    Some(page) => Some(CachedPagePin::new(&self.shared, number, page)?),
                    None => None,
                }
            };
            if let Some(pin) = pin {
                // Page bookkeeping and the cache lock must finish before speculative I/O.
                self.prefetch_after_read(number);
                return Ok(Some(pin));
            }
            self.populate_page_window(file, number, window)?;
        }
    }

    /// Applies a mapping mutation only while backing and epoch are current.
    ///
    /// The caller already owns MM metadata. `publish` runs under cache-index
    /// exclusion and must not allocate, enter cached I/O, invoke callbacks,
    /// acquire MM metadata, or access faultable memory. The operation grants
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
        let publish_current = |cache: &mut super::CachedPages| {
            let end = (u64::from(number) + 1) * PAGE_SIZE as u64;
            if self.shared.updating.load(Ordering::Acquire)
                || self
                    .shared
                    .mapping_update_in_progress
                    .load(Ordering::Acquire)
                || self.mapping_epoch() != epoch
                || end > self.shared.len()
                || !cache
                    .get_mut(&number)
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
                            && cache.get(&n).is_some_and(|page| page.paddr().is_ok())
                    }) {
                        cached |= 1 << bit;
                    }
                }
            }
            publish().map(Some)
        };
        #[cfg(feature = "venuos-fault-metrics")]
        {
            let result =
                publish_current(&mut self.shared.page_cache.lock_for_publication(&self.inner));
            if matches!(&result, Ok(Some(_)))
                && let Some(observation) = observation
            {
                observation.finish(number, cached);
            }
            result
        }
        #[cfg(not(feature = "venuos-fault-metrics"))]
        publish_current(&mut self.shared.page_cache.lock())
    }
}
