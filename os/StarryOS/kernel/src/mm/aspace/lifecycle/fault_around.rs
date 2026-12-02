//! Optional cached read prefaults using the ordinary per-page publication transaction.
use ax_fs_ng::file::CachedPagePin;
use ax_memory_addr::{PAGE_SIZE_4K, VirtAddr};
use ax_runtime::hal::paging::MappingFlags;
#[cfg(not(feature = "venuos-fault-around-batch"))]
use ax_runtime::hal::trap::PageFaultFlags;

use super::{AddrSpace, FaultResult, MmPin, PageFaultPlan};
use crate::mm::aspace::{FaultPteSnapshot, PreparedPageFault};

#[cfg(feature = "venuos-fault-around-batch")]
mod batch;

const FAULT_AROUND_PAGES: usize = if cfg!(feature = "venuos-fault-around-64") {
    u64::BITS as usize
} else if cfg!(feature = "venuos-fault-around-wide") {
    u32::BITS as usize
} else {
    u8::BITS as usize
};

impl PageFaultPlan {
    fn can_read_cached_neighbours(&self) -> bool {
        self.operation.supports_cached_neighbours()
            && (cfg!(feature = "venuos-private-read-around")
                || !self.vma_flags.contains(MappingFlags::WRITE))
    }
}

impl AddrSpace {
    pub(super) fn fault_around_window(&self, plan: &PageFaultPlan) -> Option<(u8, u64)> {
        if plan.preimage != FaultPteSnapshot::NotMapped
            || plan.swapped.is_some()
            || plan.range.size() != PAGE_SIZE_4K
            || !plan.can_read_cached_neighbours()
            || !plan.vma_flags.contains(MappingFlags::READ)
            || plan.access_flags.contains(MappingFlags::WRITE)
        {
            return None;
        }
        let entry = self.vma_root.lookup_entry(plan.vaddr)?;
        if plan.vma_flags.contains(MappingFlags::WRITE) {
            use crate::mm::{MappingSlotKey, RssKind, SlotState, VmaAccessPattern};
            if !plan.access_flags.contains(MappingFlags::READ) {
                return None;
            }
            let vma = entry.snapshot();
            match vma.advice_policy.access_pattern() {
                VmaAccessPattern::Random => return None,
                VmaAccessPattern::Normal => {
                    // An isolated touch stays a single fault. A resident file neighbour
                    // admits dense forward or backward scans within the same VMA.
                    let start = plan.range.start.as_usize();
                    let adjacent = [
                        start.checked_sub(PAGE_SIZE_4K),
                        start.checked_add(PAGE_SIZE_4K),
                    ];
                    if !adjacent.into_iter().flatten().any(|address| {
                        let va = VirtAddr::from_usize(address);
                        vma.range.contains(va)
                            && self
                                .mapping_slots
                                .get(&MappingSlotKey {
                                    space_id: self.id,
                                    va,
                                })
                                .is_some_and(|slot| {
                                    slot.state() == SlotState::Present
                                        && slot.mapping == plan.operation.mapping_id()
                                        && slot.resident_kind() == Some(RssKind::File)
                                })
                    }) {
                        return None;
                    }
                }
                VmaAccessPattern::Sequential => {}
            }
        }
        let block = plan.range.start.as_usize() & !(FAULT_AROUND_PAGES * PAGE_SIZE_4K - 1);
        #[cfg(feature = "venuos-fault-around-adaptive")]
        if !plan.vma_flags.contains(MappingFlags::WRITE)
            && !self.should_prefault_neighbours(plan, entry.snapshot(), block)
        {
            return None;
        }
        let slot = ((plan.range.start.as_usize() - block) / PAGE_SIZE_4K) as u8;
        let mut wanted = 0_u64;
        for bit in 0..FAULT_AROUND_PAGES {
            let address = VirtAddr::from_usize(block + bit * PAGE_SIZE_4K);
            if entry.snapshot().range.contains(address)
                && !self.swapped_pages.contains_key(&address)
                && FaultPteSnapshot::NotMapped.matches(address, &self.pt)
            {
                wanted |= 1 << bit;
            }
        }
        (wanted & !(1 << slot) != 0).then_some((slot, wanted))
    }

    #[cfg(feature = "venuos-fault-around-adaptive")]
    fn should_prefault_neighbours(
        &self,
        plan: &PageFaultPlan,
        vma: &crate::mm::VmaSnapshot,
        block: usize,
    ) -> bool {
        use crate::mm::{MappingSlotKey, MappingSource, RssKind, SlotState, VmaAccessPattern};

        if plan.vma_flags.contains(MappingFlags::EXECUTE)
            || !matches!(vma.group.source.as_ref(), MappingSource::File(file) if !file.shared)
        {
            return true;
        }
        match vma.advice_policy.access_pattern() {
            VmaAccessPattern::Random => false,
            VmaAccessPattern::Sequential => true,
            VmaAccessPattern::Normal => {
                // A speculatively installed page at the edge of the previous window
                // must not turn one isolated demand per window into a dense scan.
                let start = plan.range.start.as_usize();
                let adjacent = [
                    start.checked_sub(PAGE_SIZE_4K),
                    start.checked_add(PAGE_SIZE_4K),
                ];
                adjacent.into_iter().flatten().any(|address| {
                    let va = VirtAddr::from_usize(address);
                    address >= block
                        && address - block < FAULT_AROUND_PAGES * PAGE_SIZE_4K
                        && vma.range.contains(va)
                        && self
                            .mapping_slots
                            .get(&MappingSlotKey {
                                space_id: self.id,
                                va,
                            })
                            .is_some_and(|slot| {
                                slot.mapping == vma.group.id
                                    && slot.state() == SlotState::Present
                                    && slot.resident_kind() == Some(RssKind::File)
                            })
                })
            }
        }
    }

    fn prepare_around_fault(
        plan: PageFaultPlan,
        window: (u8, u64),
        neighbours: &mut ax_fs_ng::file::CachedReadNeighbours,
    ) -> Result<PreparedPageFault, FaultResult> {
        let (materialization, pins) = plan
            .operation
            .prepare_fault_read_window(
                plan.space_id,
                plan.request,
                plan.vma_flags,
                plan.access_flags,
                plan.preimage,
                window,
            )
            .map_err(|error| Self::classify_fault_error(true, error))?;
        *neighbours = pins;
        Self::prepare_fault_deposit(plan, materialization)
    }
}

impl MmPin {
    fn prepare_pinned_fault(
        &self,
        plan: PageFaultPlan,
        pin: CachedPagePin,
    ) -> Result<PreparedPageFault, FaultResult> {
        if plan.space_id != self.id() {
            return Err(FaultResult::Retry);
        }
        let materialization = plan
            .operation
            .prepare_fault_cached_pin(self, plan.request, plan.vma_flags, pin)
            .map_err(|error| AddrSpace::classify_fault_error(true, error))?;
        AddrSpace::prepare_fault_deposit(plan, materialization)
    }
    pub(super) fn resolve_page_fault_around(
        &self,
        plan: PageFaultPlan,
        vaddr: VirtAddr,
        window: Option<(u8, u64)>,
    ) -> FaultResult {
        let Some(window) = window else {
            return self.resolve_page_fault_plan_with(plan, vaddr, AddrSpace::prepare_page_fault);
        };
        let mapping = plan.operation.mapping_id();
        let origin = plan.range.start;
        let mut neighbours = alloc::vec::Vec::new();
        let result = self.resolve_page_fault_plan_with(plan, vaddr, |plan| {
            AddrSpace::prepare_around_fault(plan, window, &mut neighbours)
        });
        if !matches!(result, FaultResult::Handled) {
            return result;
        }
        #[cfg(feature = "venuos-fault-around-batch")]
        self.resolve_read_batch(origin, mapping, neighbours);
        #[cfg(not(feature = "venuos-fault-around-batch"))]
        for (offset, pin) in neighbours {
            let Some(raw) = origin
                .as_usize()
                .checked_add_signed(isize::from(offset) * PAGE_SIZE_4K as isize)
            else {
                continue;
            };
            let address = VirtAddr::from_usize(raw);
            // Plan each leaf after the previous commit. No epoch is refreshed
            // across preparation, so concurrent VMA/PTE changes retain the
            // ordinary stale-plan cancellation and swap checks.
            let plan = {
                let aspace = self.0.aspace.lock();
                aspace.plan_page_fault(
                    address,
                    PageFaultFlags::READ,
                    self.0.transparent_huge_page_mode(),
                )
            };
            let Ok(plan) = plan else {
                continue;
            };
            if plan.operation.mapping_id() != mapping
                || plan.preimage != FaultPteSnapshot::NotMapped
                || plan.swapped.is_some()
                || plan.range.size() != PAGE_SIZE_4K
                || !plan.can_read_cached_neighbours()
                || !plan.vma_flags.contains(MappingFlags::READ)
            {
                continue;
            }
            let _ = self.resolve_page_fault_plan_with(plan, address, |plan| {
                self.prepare_pinned_fault(plan, pin)
            });
        }
        result
    }
}

#[cfg(all(test, axtest, feature = "venuos-private-read-around"))]
mod tests {
    use alloc::sync::Arc;

    use ax_fs_ng::{file::CachedFile, vfs::FileBackend};
    use ax_runtime::hal::trap::PageFaultFlags;
    use axfs_ng_vfs::{Location, Mountpoint, NodePermission};

    use super::*;
    use crate::mm::{
        MappingOperation, MmHandle, SharedAddrSpace, VmaAccessPattern, VmaAdviceUpdate,
    };

    #[axtest::axtest]
    fn private_read_window_obeys_density_advice_and_cow() {
        let (fs, memory) = crate::pseudofs::MemoryFs::new_with_handle();
        let entry = memory.create_anonymous_file(
            "private-window",
            NodePermission::from_bits_truncate(0o600),
            0,
            0,
        );
        let cache =
            CachedFile::get_or_create(Location::new(Mountpoint::new_root(&fs), entry)).unwrap();
        let size = (FAULT_AROUND_PAGES + 2) * PAGE_SIZE_4K;
        cache.write_at(&alloc::vec![0x41; size][..], 0).unwrap();
        let start = VirtAddr::from_usize(0x4c00_0000);
        let writable = MappingFlags::READ | MappingFlags::WRITE | MappingFlags::USER;
        let read = PageFaultFlags::READ | PageFaultFlags::USER;
        let mut space = AddrSpace::new_empty(start, size).unwrap();
        space
            .map(
                start,
                size,
                writable,
                false,
                MappingOperation::new_cow(
                    start,
                    PAGE_SIZE_4K,
                    FileBackend::Cached(cache.clone()),
                    0,
                    None,
                    false,
                ),
            )
            .unwrap();
        let handle = MmHandle::from_arc(Arc::new(SharedAddrSpace::new(space))).unwrap();
        let pin = handle.pin().unwrap();
        let address = |n: usize| start + n * PAGE_SIZE_4K;
        let fault = |n| {
            assert_eq!(
                pin.handle_page_fault_with_available_memory(address(n), read, usize::MAX),
                FaultResult::Handled
            )
        };
        fault(0);
        fault(4);
        assert_eq!(pin.lock().resident_page_counts().file, 2);
        let advise = |pattern| {
            pin.lock()
                .advise_vma_policy(start, size, VmaAdviceUpdate::AccessPattern(pattern))
                .unwrap()
        };
        advise(VmaAccessPattern::Random);
        fault(1);
        assert_eq!(pin.lock().resident_page_counts().file, 3);
        advise(VmaAccessPattern::Normal);
        fault(2);
        // Writable private scans keep using the resident neighbour across windows.
        fault(FAULT_AROUND_PAGES);
        assert!(pin.lock().pt.query(address(FAULT_AROUND_PAGES + 1)).is_ok());
        let original = {
            let space = pin.lock();
            let (pa, flags, _) = space
                .pt
                .query(address(3))
                .expect("adjacent cached page must be prefaulted");
            assert!(flags.contains(MappingFlags::READ) && !flags.contains(MappingFlags::WRITE));
            pa
        };
        assert_eq!(
            pin.handle_page_fault_result(address(3), PageFaultFlags::WRITE | PageFaultFlags::USER),
            FaultResult::Handled
        );
        let mut space = pin.lock();
        let (copy, flags, _) = space.pt.query(address(3)).unwrap();
        assert_ne!(copy, original);
        assert!(flags.contains(MappingFlags::WRITE));
        space.write(address(3), &[0x62]).unwrap();
        drop(space);
        let mut byte = [0u8];
        cache
            .read_at(&mut byte[..], (3 * PAGE_SIZE_4K) as u64)
            .unwrap();
        assert_eq!(byte, [0x41]);
        drop(pin);
        handle.release_user_ref().unwrap().reclaim().unwrap();
    }
}
