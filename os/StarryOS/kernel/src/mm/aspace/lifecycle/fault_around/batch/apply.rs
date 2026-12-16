//! One MM receipt for a bounded set of fresh, optional read-only leaves.

use alloc::sync::Arc;

use ax_runtime::hal::paging::PagingError;

#[cfg(all(test, axtest))]
use super::TestFailure;
use super::{
    AddrSpace, FaultResult, MappingDelta, MappingSlotKey, PAGE_SIZE_4K, PageFaultApplyOutcome,
    ReadBatchInstall, ResidentDelta, RssKind,
};
use crate::mm::aspace::{
    CommitMutationError, MutationPublication, PteDelta, TlbRange,
    backend::rollback_live_mapped_pages,
    objects::{MappingGraphReservation, PageObject},
};

impl AddrSpace {
    pub(super) fn apply_read_batch(
        &mut self,
        batch: &mut ReadBatchInstall,
        pages: &[Arc<PageObject>],
        graph: &mut [MappingGraphReservation<'_>],
    ) -> PageFaultApplyOutcome {
        if batch.leaves.iter().any(|leaf| {
            let plan = &leaf.attempt.prepared().plan;
            !self.prepared_fault_is_current(leaf.attempt.prepared())
                || self.mapping_slots.contains_key(&MappingSlotKey {
                    space_id: self.id,
                    va: plan.range.start,
                })
        }) {
            return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
        }
        let mut mutation = self.mutation_gate.begin_fresh_mapping(self.id);
        for range in &batch.ranges {
            let Some(range) = TlbRange::new(range.start, range.size()) else {
                return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
            };
            mutation.add_tlb_range(range);
        }
        if let Some(request) = self.mutation_gate.pending_overlap_request(&mutation) {
            return PageFaultApplyOutcome::CancelPendingTlb {
                request,
                targets: self.tlb_targets(),
            };
        }
        let Some(epoch) = mutation.receipt().base_epoch.checked_next() else {
            return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
        };
        let operation = batch.leaves[0].attempt.prepared().plan.operation.clone();
        let mut applied = 0;
        #[cfg(all(test, axtest))]
        let failure = batch.failure;
        let result: Result<Option<()>, PagingError> =
            operation.with_current_page_backings(pages, || {
                let _structure = self.pte_domain.lock_structure();
                // Retained backing pins and the IRQ-saving structure lock cover
                // every data clean, the instruction sync, and all PTE publication.
                let mut needs_instruction_sync = false;
                for leaf in &batch.leaves {
                    let prepared = leaf.attempt.prepared();
                    let owner = prepared
                        .materialization
                        .owner()
                        .expect("prepared read batch retains each owner");
                    let flags = prepared
                        .materialization
                        .pte_flags()
                        .expect("prepared read batch retains read permissions");
                    needs_instruction_sync |=
                        owner
                            .page
                            .clean_executable_mapping_data(owner.paddr, PAGE_SIZE_4K, flags);
                }
                if needs_instruction_sync {
                    ax_cpu::cache::flush_icache_all();
                }
                for leaf in &mut batch.leaves {
                    self.pte_domain.with_locked_range(
                        leaf.attempt.prepared().plan.range,
                        || {
                            let Some(deposit) = leaf.attempt.take_map_deposit() else {
                                return Err(PagingError::NotMapped);
                            };
                            if let Err(failure) = self.pt.try_map_page_with(deposit) {
                                let (error, deposit) = failure.into_parts();
                                leaf.attempt.restore_map_deposit(deposit);
                                return Err(error);
                            }
                            Ok(())
                        },
                    )?;
                    applied += 1;
                    #[cfg(all(test, axtest))]
                    if failure == Some(TestFailure::AfterPte) {
                        return Err(PagingError::NoMemory);
                    }
                }
                Ok(())
            });
        if !matches!(result, Ok(Some(()))) {
            return if applied == 0 {
                PageFaultApplyOutcome::Cancel(FaultResult::Retry)
            } else {
                self.rollback_read_batch(batch, pages, applied)
            };
        }
        for (leaf, reservation) in batch.leaves.iter_mut().zip(graph) {
            let publication = leaf
                .publication
                .take()
                .expect("read batch consumes each reserved slot once");
            if self
                .apply_slot_publication_with(
                    &leaf.attempt.prepared().plan.operation,
                    publication,
                    |slot| slot.publish_reserved(reservation),
                )
                .is_err()
            {
                return self.rollback_read_batch(batch, pages, applied);
            }
            batch.published_owners += 1;
            #[cfg(all(test, axtest))]
            if failure == Some(TestFailure::AfterOwner) {
                return self.rollback_read_batch(batch, pages, applied);
            }
        }
        let count = batch.leaves.len() as u32; // bounded by the aligned window
        mutation.set_pte_delta(PteDelta {
            mapped: count,
            ..PteDelta::default()
        });
        mutation.set_mapping_delta(MappingDelta {
            attached: count,
            ..MappingDelta::default()
        });
        mutation.set_resident_delta(ResidentDelta::for_pages(
            Some(RssKind::File),
            i64::from(count),
        ));
        match self.publish_fresh_base_faults(mutation) {
            Ok(MutationPublication::Complete) => {
                PageFaultApplyOutcome::Complete(FaultResult::Handled)
            }
            Ok(MutationPublication::PendingTlb)
            | Err(CommitMutationError::PublishedPendingTlb(_)) => {
                if let Some(request) = self.mutation_gate.pending_request(self.id, epoch) {
                    PageFaultApplyOutcome::PendingTlb {
                        request,
                        targets: self.tlb_targets(),
                    }
                } else {
                    self.mutation_gate.mark_needs_repair();
                    PageFaultApplyOutcome::NeedsRepair(FaultResult::Retry)
                }
            }
            Err(CommitMutationError::Unpublished(_)) => {
                self.rollback_read_batch(batch, pages, applied)
            }
        }
    }

    fn rollback_read_batch(
        &mut self,
        batch: &mut ReadBatchInstall,
        pages: &[Arc<PageObject>],
        applied: usize,
    ) -> PageFaultApplyOutcome {
        // This batch owns every unconsumed provider share. Generic backend
        // rollback would cancel those shares too, possibly consuming another
        // publisher's pin. Remove only our fresh PTEs, invalidate translations,
        // then detach slots; the caller cancels its remaining shares once.
        let context = batch
            .rollback
            .take()
            .expect("batch owns its rollback context");
        let range = ax_memory_addr::VirtAddrRange::new(
            batch.ranges[0].start,
            batch.ranges.last().expect("batch is nonempty").end,
        );
        let removed = rollback_live_mapped_pages(
            &mut self.pt,
            batch
                .ranges
                .iter()
                .zip(pages)
                .take(applied)
                .map(|(range, page)| (range.start, page.frame().paddr(), PAGE_SIZE_4K)),
            range,
            context,
        );
        if removed
            && batch
                .ranges
                .iter()
                .all(|range| self.detach_mapping_slots(*range).is_ok())
        {
            PageFaultApplyOutcome::Cancel(FaultResult::Retry)
        } else {
            self.mutation_gate.mark_needs_repair();
            PageFaultApplyOutcome::NeedsRepair(FaultResult::Retry)
        }
    }
}
