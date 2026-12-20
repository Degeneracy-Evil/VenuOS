//! Bounded optional read mappings, with one owner for every prepared resource.

use alloc::{sync::Arc, vec::Vec};

use ax_fs_ng::file::CachedReadNeighbours;
use ax_memory_addr::{PAGE_SIZE_4K, VirtAddr, VirtAddrRange};
use ax_runtime::hal::{paging::MappingFlags, trap::PageFaultFlags};
use heapless::Vec as InlineVec;

use crate::mm::aspace::{
    AddrSpace, FaultPteSnapshot, FaultResult, MappingDelta, MappingSlotKey, MmPin,
    PageFaultApplyAttempt, PageFaultApplyOutcome, PreparedPageFault, PreparedSlotPublication,
    ResidentDelta, RssKind,
    backend::{MappingMutationContext, ProviderPublication},
    objects::{MappingGraphReservation, PageObject},
    vma::MappingId,
};

mod apply;

type ReadBatchGraph<'a> = InlineVec<MappingGraphReservation<'a>, { super::FAULT_AROUND_PAGES }>;

struct PreparedReadLeaf {
    attempt: PageFaultApplyAttempt,
    publication: Option<PreparedSlotPublication>,
}

struct PreparedReadBatch {
    pages: Vec<Arc<PageObject>>,
    install: ReadBatchInstall,
}

struct ReadBatchInstall {
    leaves: Vec<PreparedReadLeaf>,
    ranges: Vec<VirtAddrRange>,
    rollback: Option<MappingMutationContext>,
    published_owners: usize,
    #[cfg(all(test, axtest))]
    failure: Option<TestFailure>,
}

impl PreparedReadLeaf {
    fn reserve_slot(prepared: &PreparedPageFault) -> Option<PreparedSlotPublication> {
        let owner = prepared.materialization.owner()?;
        if owner.provider_publication != ProviderPublication::Pending
            || owner.resident_kind != Some(RssKind::File)
            || prepared.materialization.pte_flags().is_none_or(|flags| {
                !flags.contains(MappingFlags::READ) || flags.contains(MappingFlags::WRITE)
            })
        {
            return None;
        }
        prepared.fresh_slot_publication()
    }
}

impl MmPin {
    pub(super) fn resolve_read_batch(
        &self,
        origin: VirtAddr,
        mapping: MappingId,
        neighbours: CachedReadNeighbours,
    ) {
        let Some(mut batch) = self.prepare_read_batch(origin, mapping, neighbours) else {
            return;
        };
        let outcome = self.apply_prepared_read_batch(&mut batch);
        self.finish_read_batch(batch, outcome);
    }

    fn apply_prepared_read_batch(&self, batch: &mut PreparedReadBatch) -> PageFaultApplyOutcome {
        // Each claim is tied to a retained page. The batch consumes the
        // claims under the MM lock and releases any unused claims here.
        let mut graph = ReadBatchGraph::new();
        for page in &batch.pages {
            let Ok(reservation) = page.reserve_slot_graph() else {
                return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
            };
            if graph.push(reservation).is_err() {
                return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
            }
        }
        #[cfg(feature = "venuos-fault-metrics")]
        return venuos_fault_metrics::measure_lock(
            venuos_fault_metrics::LockSite::MmApply,
            self.id().get(),
            || self.0.aspace.lock(),
            |aspace| aspace.apply_read_batch(&mut batch.install, &batch.pages, &mut graph),
        );
        #[cfg(not(feature = "venuos-fault-metrics"))]
        self.0
            .aspace
            .lock()
            .apply_read_batch(&mut batch.install, &batch.pages, &mut graph)
    }

    fn prepare_read_batch(
        &self,
        origin: VirtAddr,
        mapping: MappingId,
        neighbours: CachedReadNeighbours,
    ) -> Option<PreparedReadBatch> {
        if neighbours.is_empty() || neighbours.len() >= super::FAULT_AROUND_PAGES {
            return None;
        }
        let count = neighbours.len();
        let mut plans = Vec::new();
        let mut batch = PreparedReadBatch {
            pages: Vec::new(),
            install: ReadBatchInstall {
                leaves: Vec::new(),
                ranges: Vec::new(),
                rollback: Some(MappingMutationContext::for_published_mutation(count).ok()?),
                published_owners: 0,
                #[cfg(all(test, axtest))]
                failure: None,
            },
        };
        plans.try_reserve(count).ok()?;
        batch.install.leaves.try_reserve(count).ok()?;
        batch.pages.try_reserve(count).ok()?;
        batch.install.ranges.try_reserve(count).ok()?;
        {
            let aspace = self.0.aspace.lock();
            // The demanded leaf has already installed the table shared by
            // this aligned window. Stale/moved roots simply skip speculation.
            if !aspace
                .pt
                .query(origin)
                .is_ok_and(|(_, _, size)| size == PAGE_SIZE_4K)
            {
                return None;
            }
            let block = origin.as_usize() & !(super::FAULT_AROUND_PAGES * PAGE_SIZE_4K - 1);
            for (offset, pin) in neighbours {
                let Some(raw) = origin
                    .as_usize()
                    .checked_add_signed(isize::from(offset) * PAGE_SIZE_4K as isize)
                else {
                    continue;
                };
                if raw == origin.as_usize()
                    || raw & !(super::FAULT_AROUND_PAGES * PAGE_SIZE_4K - 1) != block
                {
                    continue;
                }
                let address = VirtAddr::from_usize(raw);
                if plans
                    .last()
                    .is_some_and(|(plan, _): &(super::PageFaultPlan, _)| {
                        plan.range.start >= address
                    })
                {
                    continue;
                }
                let Ok(plan) = aspace.plan_page_fault(
                    address,
                    PageFaultFlags::READ,
                    self.0.transparent_huge_page_mode(),
                ) else {
                    continue;
                };
                if plan.operation.mapping_id() == mapping
                    && plan.preimage == FaultPteSnapshot::NotMapped
                    && plan.swapped.is_none()
                    && plan.range.size() == PAGE_SIZE_4K
                    && plan.vma_flags.contains(MappingFlags::READ)
                    && plan.can_read_cached_neighbours()
                {
                    plans.push((plan, pin));
                }
            }
        }
        for (plan, pin) in plans {
            let Ok(prepared) = self.prepare_pinned_fault(plan, pin) else {
                continue;
            };
            let publication = match PreparedReadLeaf::reserve_slot(&prepared) {
                Some(publication) => publication,
                None => {
                    if prepared.cancel().is_err() {
                        self.0.aspace.lock().mutation_gate.mark_needs_repair();
                    }
                    continue;
                }
            };
            batch.install.ranges.push(prepared.plan.range);
            batch.pages.push(
                prepared
                    .materialization
                    .owner()
                    .expect("validated read leaf retains its owner")
                    .page
                    .clone(),
            );
            batch.install.leaves.push(PreparedReadLeaf {
                attempt: prepared.into_apply_attempt(),
                publication: Some(publication),
            });
        }
        (!batch.install.leaves.is_empty()).then_some(batch)
    }

    fn finish_read_batch(&self, batch: PreparedReadBatch, outcome: PageFaultApplyOutcome) {
        let (quarantined, pending, installed) = match outcome {
            PageFaultApplyOutcome::Complete(FaultResult::Handled) => (false, None, true),
            PageFaultApplyOutcome::PendingTlb { request, targets } => {
                (false, Some((request, targets)), true)
            }
            PageFaultApplyOutcome::CancelPendingTlb { request, targets } => {
                (false, Some((request, targets)), false)
            }
            PageFaultApplyOutcome::NeedsRepair(_) => (true, None, false),
            _ => (false, None, false),
        };
        let PreparedReadBatch {
            pages,
            install:
                ReadBatchInstall {
                    leaves,
                    ranges,
                    published_owners,
                    ..
                },
        } = batch;
        let mut cancelled = true;
        // The published prefix has already consumed its provider shares.
        // Release its prepared objects without cancelling another MM's pins.
        for leaf in leaves.into_iter().skip(published_owners) {
            if quarantined {
                leaf.attempt.release_to_repair_state();
            } else {
                cancelled &= leaf.attempt.cancel().is_ok();
            }
        }
        if !cancelled {
            self.0.aspace.lock().mutation_gate.mark_needs_repair();
        }
        if let Some((request, targets)) = pending
            && AddrSpace::flush_tlb_requests(core::slice::from_ref(&request), &targets).is_ok()
        {
            let _ = self
                .0
                .aspace
                .lock()
                .acknowledge_tlb_requests(core::slice::from_ref(&request));
        }
        if installed {
            for range in ranges {
                // Preparation selected absent leaves; apply revalidated every
                // preimage before publishing this optional read-only batch.
                ax_cpu::mmu::update_mmu_cache_new_mapping(range.start);
            }
        }
        // Keep all backing alive through cancellation, pending TLB service
        // and local updates, after every MM and cache guard has been released.
        drop(pages);
    }
}

#[cfg(all(test, axtest))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum TestFailure {
    AfterPte,
    AfterOwner,
}

#[cfg(all(test, axtest))]
mod tests {
    use ax_fs_ng::{file::CachedFile, vfs::FileBackend};
    use ax_runtime::hal::paging::PagingError;
    use axfs_ng_vfs::{Location, Mountpoint, NodePermission, VfsError};

    use super::*;
    use crate::mm::aspace::lifecycle::{MM_REGISTRY, MmHandle};

    #[axtest::axtest]
    fn optional_read_batch_cancellation_preserves_other_publishers() {
        #[derive(Clone, Copy, Debug)]
        enum Failure {
            Stale,
            PartialPte,
            PartialOwner,
            Commit,
        }
        for failure in [
            Failure::Stale,
            Failure::PartialPte,
            Failure::PartialOwner,
            Failure::Commit,
        ] {
            let (filesystem, memory_fs) = crate::pseudofs::MemoryFs::new_with_handle();
            let entry = memory_fs.create_anonymous_file(
                "batch-cancellation",
                NodePermission::from_bits_truncate(0o600),
                0,
                0,
            );
            let cache =
                CachedFile::get_or_create(Location::new(Mountpoint::new_root(&filesystem), entry))
                    .unwrap();
            cache
                .write_at(&alloc::vec![0x41; PAGE_SIZE_4K * 3][..], 0)
                .unwrap();
            let start = VirtAddr::from_usize(0x4b00_0000);
            let size = PAGE_SIZE_4K * 3;
            let flags = MappingFlags::READ | MappingFlags::USER;
            let space = Arc::new(crate::mm::SharedAddrSpace::new(
                AddrSpace::new_empty(start, size).unwrap(),
            ));
            let owner = MmHandle::from_arc(space.clone()).unwrap();
            let operation = crate::mm::aspace::backend::MappingOperation::new_cow(
                start,
                PAGE_SIZE_4K,
                FileBackend::Cached(cache.clone()),
                0,
                None,
                false,
            );
            space
                .lock()
                .map(start, size, flags, false, operation.clone())
                .unwrap();
            let pin = owner.pin().unwrap();
            let plan = space
                .lock()
                .plan_page_fault(
                    start,
                    PageFaultFlags::READ,
                    pin.0.transparent_huge_page_mode(),
                )
                .unwrap_or_else(|_| panic!("demand plan failed"));
            assert!(matches!(
                pin.resolve_page_fault_plan(plan, start),
                FaultResult::Handled
            ));
            // The existing MM pin must make neighbour preparation independent
            // of registry availability, including cancellation-only batches.
            let registry = MM_REGISTRY.lock();
            let mut batch = pin
                .prepare_read_batch(
                    start,
                    operation.mapping_id(),
                    alloc::vec![
                        (1, cache.pin_read_page(1).unwrap().unwrap()),
                        (2, cache.pin_read_page(2).unwrap().unwrap()),
                    ],
                )
                .unwrap();
            drop(registry);
            // A second independently owned publication share for the first
            // neighbour must survive every cancellation point of this batch.
            let other_plan = space
                .lock()
                .plan_page_fault(
                    start + PAGE_SIZE_4K,
                    PageFaultFlags::READ,
                    pin.0.transparent_huge_page_mode(),
                )
                .unwrap_or_else(|_| panic!("competing plan failed"));
            let other = pin
                .prepare_pinned_fault(other_plan, cache.pin_read_page(1).unwrap().unwrap())
                .unwrap_or_else(|_| panic!("competing preparation failed"));
            {
                let mut aspace = space.lock();
                match failure {
                    Failure::Stale => aspace
                        .protect(start + PAGE_SIZE_4K, PAGE_SIZE_4K, MappingFlags::USER)
                        .unwrap(),
                    Failure::PartialPte => batch.install.failure = Some(TestFailure::AfterPte),
                    Failure::PartialOwner => batch.install.failure = Some(TestFailure::AfterOwner),
                    Failure::Commit => aspace.mutation_gate.fail_next_commit_before_publish(),
                }
                let before = aspace.vm_epoch();
                drop(aspace);
                let outcome = pin.apply_prepared_read_batch(&mut batch);
                assert!(matches!(outcome, PageFaultApplyOutcome::Cancel(_)));
                let aspace = space.lock();
                assert_eq!(aspace.vm_epoch(), before);
                assert!(!aspace.mutation_gate.needs_repair());
                assert_eq!(aspace.resident_page_counts().file, 1);
                assert!(aspace.pt.query(start).is_ok());
                for number in 1..3 {
                    assert!(matches!(
                        aspace.pt.query(start + number * PAGE_SIZE_4K),
                        Err(PagingError::NotMapped)
                    ));
                }
                drop(aspace);
                pin.finish_read_batch(batch, outcome);
            }
            assert_eq!(cache.set_len(0), Err(VfsError::ResourceBusy), "{failure:?}");
            other.cancel().unwrap();
            cache.set_len(0).unwrap();
            assert!(matches!(
                space.lock().pt.query(start),
                Err(PagingError::NotMapped)
            ));
            space.lock().unmap(start, size).unwrap();
        }
    }
}
