//! Bounded optional read mappings, with one owner for every prepared resource.

use alloc::{sync::Arc, vec::Vec};

use ax_fs_ng::file::CachedReadNeighbours;
use ax_memory_addr::{PAGE_SIZE_4K, VirtAddr, VirtAddrRange};
use ax_runtime::hal::{paging::MappingFlags, trap::PageFaultFlags};
#[cfg(feature = "venuos-fault-metrics")]
use venuos_fault_metrics::{Stage, Timer};

use crate::mm::aspace::{
    AddrSpace, FaultPteSnapshot, FaultResult, MappingDelta, MappingSlot, MappingSlotKey, MmPin,
    PageFaultApplyAttempt, PageFaultApplyOutcome, PageOrder, PreparedPageFault,
    PreparedSlotPublication, ResidentDelta, RssKind,
    backend::{
        FaultMaterialization, MappingMutationContext, ProviderPublication, PteOwnerTransition,
    },
    objects::PageObject,
    vma::MappingId,
};

mod apply;

struct PreparedReadLeaf {
    attempt: PageFaultApplyAttempt,
    publication: Option<PreparedSlotPublication>,
}

struct PreparedReadBatch {
    leaves: Vec<PreparedReadLeaf>,
    pages: Vec<Arc<PageObject>>,
    ranges: Vec<VirtAddrRange>,
    rollback: Option<MappingMutationContext>,
    #[cfg(all(test, axtest))]
    failure: Option<TestFailure>,
}

impl PreparedReadLeaf {
    fn reserve_slot(prepared: &PreparedPageFault) -> Option<PreparedSlotPublication> {
        let owner = prepared.materialization.owner()?;
        if owner.transition != PteOwnerTransition::Installed
            || owner.provider_publication != ProviderPublication::Pending
            || owner.page_size != PAGE_SIZE_4K
            || owner.va != prepared.plan.range.start
            || owner.paddr != owner.page.frame().paddr()
            || owner.page.frame().size() != PAGE_SIZE_4K
            || owner.resident_kind != Some(RssKind::File)
            || prepared.materialization.satisfied_pages() != 1
            || prepared.map_deposit.is_none()
            || prepared.materialization.pte_flags().is_none_or(|flags| {
                !flags.contains(MappingFlags::READ) || flags.contains(MappingFlags::WRITE)
            })
        {
            return None;
        }
        let slot = MappingSlot::new_with_frame_offset(
            prepared.plan.entry.operation().mapping_id(),
            prepared.plan.space_id,
            owner.va,
            PageOrder::BASE,
            owner.page.clone(),
            0,
            owner.resident_kind,
        )?;
        Some(PreparedSlotPublication {
            key: MappingSlotKey {
                space_id: prepared.plan.space_id,
                va: owner.va,
            },
            previous: None,
            replacement: Some(Arc::new(slot)),
            resident_kind: owner.resident_kind,
            provider_publication: owner.provider_publication,
            mapping_delta: MappingDelta {
                attached: 1,
                ..MappingDelta::default()
            },
            resident_delta: ResidentDelta::for_pages(owner.resident_kind, 1),
        })
    }
}

impl MmPin {
    pub(super) fn resolve_read_batch(
        &self,
        origin: VirtAddr,
        mapping: MappingId,
        neighbours: CachedReadNeighbours,
    ) {
        #[cfg(feature = "venuos-fault-metrics")]
        let prepare_timer = Timer::start();
        let Some(mut batch) = self.prepare_read_batch(origin, mapping, neighbours) else {
            return;
        };
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = prepare_timer {
            timer.finish(Stage::FaultAroundPrepare, self.id().get());
        }
        #[cfg(feature = "venuos-fault-metrics")]
        let apply_timer = Timer::start();
        #[cfg(feature = "venuos-fault-metrics")]
        let outcome = venuos_fault_metrics::measure_lock(
            venuos_fault_metrics::LockSite::MmApply,
            self.id().get(),
            || self.0.aspace.lock(),
            |aspace| aspace.apply_read_batch(&mut batch),
        );
        #[cfg(not(feature = "venuos-fault-metrics"))]
        let outcome = self.0.aspace.lock().apply_read_batch(&mut batch);
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = apply_timer {
            timer.finish(Stage::FaultAroundApply, self.id().get());
        }
        #[cfg(feature = "venuos-fault-metrics")]
        let finish_timer = Timer::start();
        self.finish_read_batch(batch, outcome);
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = finish_timer {
            timer.finish(Stage::FaultAroundFinish, self.id().get());
        }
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
        let mut pins = Vec::new();
        let mut batch = PreparedReadBatch {
            leaves: Vec::new(),
            pages: Vec::new(),
            ranges: Vec::new(),
            rollback: Some(MappingMutationContext::for_published_mutation(count).ok()?),
            #[cfg(all(test, axtest))]
            failure: None,
        };
        pins.try_reserve(count).ok()?;
        batch.leaves.try_reserve(count).ok()?;
        batch.pages.try_reserve(count).ok()?;
        batch.ranges.try_reserve(count).ok()?;
        #[cfg(feature = "venuos-fault-metrics")]
        let plan_timer = Timer::start();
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
                if batch
                    .leaves
                    .last()
                    .is_some_and(|leaf| leaf.attempt.prepared().plan.range.start >= address)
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
                if plan.entry.operation().mapping_id() == mapping
                    && plan.preimage == FaultPteSnapshot::NotMapped
                    && plan.swapped.is_none()
                    && plan.range.size() == PAGE_SIZE_4K
                    && plan.vma_flags.contains(MappingFlags::READ)
                    && !plan.vma_flags.contains(MappingFlags::WRITE)
                {
                    // Keep the plan in its final slot. Only the cache pin
                    // travels through a separate queue across the lock drop.
                    batch.leaves.push(PreparedReadLeaf {
                        attempt: PreparedPageFault {
                            plan,
                            materialization: FaultMaterialization::empty(),
                            map_deposit: None,
                        }
                        .into_apply_attempt(),
                        publication: None,
                    });
                    pins.push(pin);
                }
            }
        }
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = plan_timer {
            timer.finish(Stage::FaultAroundPlan, self.id().get());
        }
        // Resolve the pins after releasing the MM guard. retain_mut moves
        // a leaf only if preparation of an earlier neighbour failed.
        let mut pins = pins.into_iter();
        batch.leaves.retain_mut(|leaf| {
            let pin = pins.next().expect("one cache pin per planned leaf");
            #[cfg(feature = "venuos-fault-metrics")]
            let leaf_timer = Timer::start();
            let prepared = leaf.attempt.prepared_mut();
            let Ok(materialization) = self.prepare_pinned_materialization(&prepared.plan, pin)
            else {
                return false;
            };
            prepared.materialization = materialization;
            let Ok(deposit) = AddrSpace::prepare_fault_deposit_in_place(
                &mut prepared.plan,
                &mut prepared.materialization,
            ) else {
                // Deposit failure cancels the provider reservation.
                return false;
            };
            prepared.map_deposit = deposit;
            #[cfg(feature = "venuos-fault-metrics")]
            if let Some(timer) = leaf_timer {
                timer.finish(Stage::FaultAroundLeaf, self.id().get());
            }
            #[cfg(feature = "venuos-fault-metrics")]
            let slot_timer = Timer::start();
            let publication = match PreparedReadLeaf::reserve_slot(prepared) {
                Some(publication) => publication,
                None => {
                    if leaf.attempt.prepared.take().unwrap().cancel().is_err() {
                        self.0.aspace.lock().mutation_gate.mark_needs_repair();
                    }
                    return false;
                }
            };
            #[cfg(feature = "venuos-fault-metrics")]
            if let Some(timer) = slot_timer {
                timer.finish(Stage::FaultAroundSlot, self.id().get());
            }
            batch.ranges.push(prepared.plan.range);
            batch.pages.push(
                prepared
                    .materialization
                    .owner()
                    .expect("validated read leaf retains its owner")
                    .page
                    .clone(),
            );
            leaf.publication = Some(publication);
            true
        });
        (!batch.leaves.is_empty()).then_some(batch)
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
            leaves,
            pages,
            ranges,
            ..
        } = batch;
        let mut cancelled = true;
        for leaf in leaves {
            // A finished provider share is disarmed immediately. Cancelling
            // it again could consume a different MM's concurrent pin.
            if leaf.attempt.prepared.is_some() {
                if quarantined {
                    leaf.attempt.release_to_repair_state();
                } else {
                    cancelled &= leaf.attempt.cancel().is_ok();
                }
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
    use crate::{
        mm::aspace::lifecycle::{MM_REGISTRY, MmHandle},
        sync::Mutex,
    };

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
            let space = Arc::new(Mutex::new(AddrSpace::new_empty(start, size).unwrap()));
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
                    Failure::PartialPte => batch.failure = Some(TestFailure::AfterPte),
                    Failure::PartialOwner => batch.failure = Some(TestFailure::AfterOwner),
                    Failure::Commit => aspace.mutation_gate.fail_next_commit_before_publish(),
                }
                let before = aspace.vm_epoch();
                let outcome = aspace.apply_read_batch(&mut batch);
                assert!(matches!(outcome, PageFaultApplyOutcome::Cancel(_)));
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
