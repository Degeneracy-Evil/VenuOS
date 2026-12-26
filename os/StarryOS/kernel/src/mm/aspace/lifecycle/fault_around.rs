//! Optional cached read prefaults using the ordinary per-page publication transaction.
use ax_fs_ng::file::CachedPagePin;
use ax_memory_addr::{PAGE_SIZE_4K, VirtAddr};
use ax_runtime::hal::paging::MappingFlags;
#[cfg(not(feature = "venuos-fault-around-batch"))]
use ax_runtime::hal::trap::PageFaultFlags;

use super::{AddrSpace, FaultResult, MmPin, PageFaultPlan};
#[cfg(all(test, axtest, feature = "venuos-fault-around-batch"))]
use crate::mm::aspace::PreparedPageFault;
use crate::mm::aspace::{FaultPteSnapshot, MappingSlotKey, VmaAccessPattern};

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
        let pattern = entry.snapshot().advice_policy.access_pattern;
        if pattern == VmaAccessPattern::Random {
            return None;
        }
        let origin = plan.range.start.as_usize();
        let resident = |address: VirtAddr| {
            self.mapping_slots.contains_key(&MappingSlotKey {
                space_id: self.id,
                va: address,
            })
        };
        // A large sparse mapping should not install an entire cached window
        // for a single distant read. Infer direction from adjacent resident
        // leaves within this VMA. Text needs a longer run: short-lived tasks
        // frequently jump among unrelated basic blocks.
        let text = plan.vma_flags.contains(MappingFlags::EXECUTE);
        let mut first = entry.start().as_usize();
        let mut last = entry.end().as_usize();
        // A cache window can span an entire executable or shared library
        // segment. Only populate a small segment on the first miss. Require
        // evidence of a run before using a wider window, even if it would
        // fit within the VMA. Explicit sequential advice keeps the full span.
        let eager_pages = FAULT_AROUND_PAGES.min(8);
        if pattern == VmaAccessPattern::Normal && entry.size() > eager_pages * PAGE_SIZE_4K {
            let run = if text { 8 } else { 1 };
            // A cold code read can now populate an entire aligned cache
            // window. Text may branch away after only a few instructions.
            // Limit speculative PTEs (and their exit teardown) separately
            // from the larger I/O window.
            let span = if text { 4 } else { FAULT_AROUND_PAGES };
            if origin - first >= run * PAGE_SIZE_4K
                && (1..=run).all(|n| resident(VirtAddr::from_usize(origin - n * PAGE_SIZE_4K)))
            {
                first = origin;
                last = last.min(origin.saturating_add((span + 1) * PAGE_SIZE_4K));
            } else if last - origin > run * PAGE_SIZE_4K
                && (1..=run).all(|n| resident(VirtAddr::from_usize(origin + n * PAGE_SIZE_4K)))
            {
                last = origin + PAGE_SIZE_4K;
                first = first.max(origin.saturating_sub(span * PAGE_SIZE_4K));
            } else {
                return None;
            }
        }
        let block = plan.range.start.as_usize() & !(FAULT_AROUND_PAGES * PAGE_SIZE_4K - 1);
        let slot = ((plan.range.start.as_usize() - block) / PAGE_SIZE_4K) as u8;
        let mut wanted = 0_u64;
        for bit in 0..FAULT_AROUND_PAGES {
            let address = VirtAddr::from_usize(block + bit * PAGE_SIZE_4K);
            // This is a speculative pin mask only. Each actual publication
            // still plans and revalidates the leaf under the MM lock.
            if address.as_usize() >= first
                && address.as_usize() < last
                && !self.swapped_pages.contains_key(&address)
                && !resident(address)
            {
                wanted |= 1 << bit;
            }
        }
        (wanted & !(1 << slot) != 0).then_some((slot, wanted))
    }

    fn prepare_around_materialization(
        plan: &PageFaultPlan,
        mm: &MmPin,
        window: (u8, u64),
        neighbours: &mut ax_fs_ng::file::CachedReadNeighbours,
    ) -> Result<crate::mm::aspace::backend::FaultMaterialization, FaultResult> {
        let (materialization, pins) = plan
            .entry
            .operation()
            .prepare_fault_read_window(
                plan.space_id,
                Some(mm),
                plan.request,
                plan.vma_flags,
                plan.access_flags,
                plan.preimage,
                plan.mapped_page.as_ref(),
                window,
            )
            .map_err(|error| Self::classify_fault_error(true, error))?;
        *neighbours = pins;
        Ok(materialization)
    }
}

impl MmPin {
    fn prepare_pinned_materialization(
        &self,
        plan: &PageFaultPlan,
        pin: CachedPagePin,
    ) -> Result<crate::mm::aspace::backend::FaultMaterialization, FaultResult> {
        if plan.space_id != self.id() {
            return Err(FaultResult::Retry);
        }
        plan.entry
            .operation()
            .prepare_fault_cached_pin(self, plan.request, plan.vma_flags, pin)
            .map_err(|error| AddrSpace::classify_fault_error(true, error))
    }

    #[cfg(all(test, axtest, feature = "venuos-fault-around-batch"))]
    fn prepare_pinned_fault(
        &self,
        plan: PageFaultPlan,
        pin: CachedPagePin,
    ) -> Result<PreparedPageFault, FaultResult> {
        let materialization = self.prepare_pinned_materialization(&plan, pin)?;
        AddrSpace::prepare_fault_deposit(plan, materialization)
    }
    #[inline(always)]
    pub(super) fn resolve_page_fault_around(
        &self,
        plan: PageFaultPlan,
        vaddr: VirtAddr,
        window: Option<(u8, u64)>,
    ) -> FaultResult {
        let Some(window) = window else {
            return self.resolve_page_fault_plan(plan, vaddr);
        };
        let mapping = plan.entry.operation().mapping_id();
        let origin = plan.range.start;
        let mut neighbours = alloc::vec::Vec::new();
        let result = self.resolve_page_fault_plan_with(plan, vaddr, |plan| {
            AddrSpace::prepare_around_materialization(plan, self, window, &mut neighbours)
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
                self.prepare_pinned_materialization(plan, pin)
            });
        }
        result
    }
}
