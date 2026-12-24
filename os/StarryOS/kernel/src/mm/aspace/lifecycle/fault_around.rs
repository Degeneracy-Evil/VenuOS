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

impl AddrSpace {
    pub(super) fn fault_around_window(&self, plan: &PageFaultPlan) -> Option<(u8, u64)> {
        if plan.preimage != FaultPteSnapshot::NotMapped
            || plan.swapped.is_some()
            || plan.range.size() != PAGE_SIZE_4K
            || !plan.entry.operation().is_file_backed()
            || plan.vma_flags.contains(MappingFlags::WRITE)
            || !plan.vma_flags.contains(MappingFlags::READ)
            || plan.access_flags.contains(MappingFlags::WRITE)
        {
            return None;
        }
        let entry = &plan.entry;
        // Short-lived processes often execute only scattered blocks of a
        // large text segment. Avoid installing entire windows for those jumps.
        if plan.vma_flags.contains(MappingFlags::EXECUTE)
            && entry.size() > FAULT_AROUND_PAGES * PAGE_SIZE_4K
        {
            return None;
        }
        let block = plan.range.start.as_usize() & !(FAULT_AROUND_PAGES * PAGE_SIZE_4K - 1);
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

    fn prepare_around_fault(
        plan: PageFaultPlan,
        window: (u8, u64),
        neighbours: &mut ax_fs_ng::file::CachedReadNeighbours,
    ) -> Result<PreparedPageFault, FaultResult> {
        let (materialization, pins) = plan
            .entry
            .operation()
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
            .entry
            .operation()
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
        let mapping = plan.entry.operation().mapping_id();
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
            if plan.entry.operation().mapping_id() != mapping
                || plan.preimage != FaultPteSnapshot::NotMapped
                || plan.swapped.is_some()
                || plan.range.size() != PAGE_SIZE_4K
                || plan.vma_flags.contains(MappingFlags::WRITE)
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
