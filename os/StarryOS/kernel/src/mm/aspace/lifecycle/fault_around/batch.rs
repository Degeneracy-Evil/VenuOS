//! Bounded optional read mappings, with one owner for every prepared resource.

use alloc::{sync::Arc, vec::Vec};

use ax_fs_ng::file::CachedReadNeighbours;
use ax_memory_addr::{PAGE_SIZE_4K, VirtAddr, VirtAddrRange};
use ax_runtime::hal::{paging::MappingFlags, trap::PageFaultFlags};

use crate::mm::aspace::{
    AddrSpace, FaultPteSnapshot, FaultResult, MappingDelta, MappingSlot, MappingSlotKey, MmPin,
    PageFaultApplyAttempt, PageFaultApplyOutcome, PageOrder, PreparedPageFault,
    PreparedSlotPublication, ResidentDelta, RssKind,
    backend::{MappingMutationContext, ProviderPublication, PteOwnerTransition},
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
            prepared.plan.operation.mapping_id(),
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
        let Some(mut batch) = self.prepare_read_batch(origin, mapping, neighbours) else {
            return;
        };
        #[cfg(feature = "venuos-fault-metrics")]
        let outcome = venuos_fault_metrics::measure_lock(
            venuos_fault_metrics::LockSite::MmApply,
            self.id().get(),
            || self.0.aspace.lock(),
            |aspace| aspace.apply_read_batch(&mut batch),
        );
        #[cfg(not(feature = "venuos-fault-metrics"))]
        let outcome = self.0.aspace.lock().apply_read_batch(&mut batch);
        self.finish_read_batch(batch, outcome);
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
            leaves: Vec::new(),
            pages: Vec::new(),
            ranges: Vec::new(),
            rollback: Some(MappingMutationContext::for_published_mutation(count).ok()?),
            #[cfg(all(test, axtest))]
            failure: None,
        };
        plans.try_reserve(count).ok()?;
        batch.leaves.try_reserve(count).ok()?;
        batch.pages.try_reserve(count).ok()?;
        batch.ranges.try_reserve(count).ok()?;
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
                    && !plan.vma_flags.contains(MappingFlags::WRITE)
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
            batch.ranges.push(prepared.plan.range);
            batch.pages.push(
                prepared
                    .materialization
                    .owner()
                    .expect("validated read leaf retains its owner")
                    .page
                    .clone(),
            );
            batch.leaves.push(PreparedReadLeaf {
                attempt: prepared.into_apply_attempt(),
                publication: Some(publication),
            });
        }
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

    #[cfg(feature = "venuos-fault-around-adaptive")]
    #[axtest::axtest]
    fn adaptive_cached_reads_batch_only_within_a_dense_mapping_window() -> axtest::AxTestResult {
        use crate::mm::aspace::{MappingOperation, VmaAccessPattern, VmaAdviceUpdate};

        let (filesystem, memory_fs) = crate::pseudofs::MemoryFs::new_with_handle();
        let entry = memory_fs.create_anonymous_file(
            "adaptive-read-window",
            NodePermission::from_bits_truncate(0o600),
            0,
            0,
        );
        let cache =
            CachedFile::get_or_create(Location::new(Mountpoint::new_root(&filesystem), entry))
                .unwrap();
        let window = super::super::FAULT_AROUND_PAGES;
        let second_mapping = window + 3;
        let page_count = second_mapping + 3;
        // All file pages are cached. Only actual PTEs distinguish demand reads
        // from speculative aliases here; cache residency is identical in both.
        let contents = alloc::vec![0x41; page_count * PAGE_SIZE_4K];
        assert_eq!(cache.write_at(&contents[..], 0).unwrap(), contents.len());
        let base = VirtAddr::from_usize(0x4c00_0000);
        let address = |page: usize| base + page * PAGE_SIZE_4K;
        let size = page_count * PAGE_SIZE_4K;
        let space = Arc::new(Mutex::new(AddrSpace::new_empty(base, size).unwrap()));
        let owner = MmHandle::from_arc(space.clone()).unwrap();
        let pin = owner.pin().unwrap();
        for (first, end) in [(0, second_mapping), (second_mapping, page_count)] {
            let operation = MappingOperation::new_cow(
                address(first),
                PAGE_SIZE_4K,
                FileBackend::Cached(cache.clone()),
                0,
                None,
                false,
            );
            space
                .lock()
                .map(
                    address(first),
                    (end - first) * PAGE_SIZE_4K,
                    MappingFlags::READ | MappingFlags::USER,
                    false,
                    operation,
                )
                .unwrap();
        }
        let read = |page| {
            assert!(matches!(
                pin.handle_page_fault_with_available_memory(
                    address(page),
                    PageFaultFlags::READ,
                    usize::MAX
                ),
                FaultResult::Handled
            ));
        };
        let mapping = |page| space.lock().query_mapping(address(page));
        read(0);
        assert!(mapping(0).is_some());
        let single_read_resident = space.lock().resident_page_counts().file;
        if single_read_resident != 1 {
            space.lock().unmap(base, size).unwrap();
            axtest::axtest_println!(
                "isolated read mapped neighbours: {single_read_resident} resident file pages"
            );
            return axtest::AxTestResult::Failed;
        }

        read(1);
        for page in 0..window {
            let (physical, flags) = mapping(page).expect("dense read missed a cached page");
            assert_eq!(
                physical,
                cache.pin_cached_page(page as u32).unwrap().paddr()
            );
            assert!(!flags.contains(MappingFlags::WRITE));
        }
        assert!(mapping(window).is_none());
        read(window);
        assert!(
            mapping(window + 1).is_none(),
            "previous window trained an isolated read"
        );
        read(window + 1);
        assert!(mapping(window + 2).is_some());
        assert!(
            mapping(second_mapping).is_none(),
            "batch crossed a VMA boundary"
        );

        // The adjacent VMA names the same file starting again at file offset 0.
        read(second_mapping);
        assert_eq!(
            mapping(second_mapping).unwrap().0,
            cache.pin_cached_page(0).unwrap().paddr()
        );
        assert!(
            mapping(second_mapping + 1).is_none(),
            "independent mapping inherited dense reads"
        );
        space
            .lock()
            .advise_vma_policy(
                address(second_mapping),
                3 * PAGE_SIZE_4K,
                VmaAdviceUpdate::AccessPattern(VmaAccessPattern::Random),
            )
            .unwrap();
        read(second_mapping + 1);
        assert!(
            mapping(second_mapping + 2).is_none(),
            "random advice mapped an untouched page"
        );
        space.lock().unmap(base, size).unwrap();
        axtest::AxTestResult::Ok
    }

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
