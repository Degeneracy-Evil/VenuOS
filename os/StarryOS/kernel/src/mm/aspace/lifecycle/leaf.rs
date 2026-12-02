//! Exclusive structural access and concurrent installations into existing leaf tables.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use ax_memory_addr::PAGE_SIZE_4K;
use ax_runtime::task::sync::WaitQueue;

use super::super::{
    AddrSpace, CommitMutationError, FaultPteSnapshot, FaultResult, MappingDelta, MappingSlot,
    MappingSlotKey, MutationPublication, PageFaultApplyAttempt, PageFaultApplyOutcome, PageOrder,
    PageState, PreparedPageFault, PreparedSlotPublication, ProviderPublication, PteDelta,
    PteOwnerTransition, ResidentDelta,
};
use crate::sync::{LockdepMutexExt, Mutex, MutexGuard};

/// Serializes ordinary MM access and pins the page-table hierarchy for fresh leaf installs.
/// The metadata mutex is private: even callers retaining a fork child's Arc use this gate.
pub struct SharedAddrSpace {
    space: Mutex<AddrSpace>,
    /// One bit per PTE stripe. Only admitted installers bypass the writer drain.
    active: AtomicU64,
    writers: AtomicUsize,
    drained: WaitQueue,
}

impl SharedAddrSpace {
    pub fn new(space: AddrSpace) -> Self {
        Self {
            space: Mutex::new(space),
            active: AtomicU64::new(0),
            writers: AtomicUsize::new(0),
            drained: WaitQueue::new(),
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, AddrSpace> {
        self.lock_with(|| self.space.lock())
    }

    pub(in crate::mm::aspace) fn lock_unpublished_child(
        &self,
        subclass: u32,
    ) -> MutexGuard<'_, AddrSpace> {
        self.lock_with(|| self.space.lock_nested(subclass))
    }

    fn lock_with<'a>(
        &'a self,
        acquire: impl Fn() -> MutexGuard<'a, AddrSpace>,
    ) -> MutexGuard<'a, AddrSpace> {
        let guard = acquire();
        if self.active.load(Ordering::Acquire) == 0 {
            return guard;
        }
        // Register while holding the admission mutex. A stream of new installers
        // cannot overtake a waiting structural writer.
        self.writers.fetch_add(1, Ordering::Relaxed);
        drop(guard);
        self.drained
            .wait_until(|| self.active.load(Ordering::Acquire) == 0);
        let guard = acquire();
        self.writers.fetch_sub(1, Ordering::Relaxed);
        guard
    }

    pub fn try_lock(&self) -> Option<MutexGuard<'_, AddrSpace>> {
        let guard = self.space.try_lock()?;
        (self.active.load(Ordering::Acquire) == 0).then_some(guard)
    }

    pub(crate) fn is_owned_by_current(&self) -> bool {
        // SAFETY: inspecting ownership does not acquire or release the raw mutex.
        unsafe { self.space.raw() }.is_owned_by_current()
    }

    // The only lock sections that may overlap an admitted hardware store.
    // Their callbacks operate on metadata and never borrow the leaf table.
    fn with_leaf_metadata<R>(
        &self,
        _mm: super::super::AddressSpaceId,
        work: impl FnOnce(&mut AddrSpace) -> R,
    ) -> R {
        #[cfg(feature = "venuos-fault-metrics")]
        return venuos_fault_metrics::measure_lock(
            venuos_fault_metrics::LockSite::MmApply,
            _mm.get(),
            || self.space.lock(),
            work,
        );
        #[cfg(not(feature = "venuos-fault-metrics"))]
        work(&mut self.space.lock())
    }

    fn admit<'mm, 'fault>(
        &'mm self,
        prepared: &'fault PreparedPageFault,
    ) -> Option<LeafLease<'mm, 'fault>> {
        let deposit = prepared.map_deposit.as_ref()?;
        let owner = prepared.materialization.owner()?;
        if !deposit.targets_existing_base_leaf()
            || !prepared
                .plan
                .operation
                .can_revalidate_fault_backing(&owner.page)
        {
            return None;
        }
        let publication = prepared.fresh_slot_publication()?;
        let plan = &prepared.plan;
        self.with_leaf_metadata(plan.space_id, |space| {
            let bit = 1u64 << space.pte_domain.stripe_index(plan.range.start);
            if self.writers.load(Ordering::Relaxed) != 0
                || self.active.load(Ordering::Relaxed) & bit != 0
                || space.mutation_gate.needs_repair()
                || space.id != plan.space_id
                || (space.vm_epoch() != plan.base_epoch
                    && !space.can_reuse_prepared_fault(space.vm_epoch(), prepared))
                || space.swapped_pages.contains_key(&plan.range.start)
                || !space.page_fault_vma_is_current(plan)
                || space.mapping_slots.contains_key(&MappingSlotKey {
                    space_id: space.id,
                    va: plan.range.start,
                })
            {
                return None;
            }
            let mutation = space.prepare_fresh_pte_mutation_range(plan.range.start, PAGE_SIZE_4K);
            if space
                .mutation_gate
                .pending_overlap_request(&mutation)
                .is_some()
            {
                return None;
            }
            let root = space.materialized_root();
            self.active.fetch_or(bit, Ordering::AcqRel);
            Some(LeafLease {
                shared: self,
                bit,
                root,
                prepared,
                publication: Some(publication),
            })
        })
    }

    pub(super) fn apply_fault(&self, attempt: &mut PageFaultApplyAttempt) -> PageFaultApplyOutcome {
        let result = self.admit(attempt.prepared()).map(LeafLease::apply);
        if let Some(outcome) = result {
            if matches!(outcome, PageFaultApplyOutcome::Complete(_)) {
                drop(attempt.take_prepared());
            }
            return outcome;
        }
        #[cfg(feature = "venuos-fault-metrics")]
        return venuos_fault_metrics::measure_lock(
            venuos_fault_metrics::LockSite::MmApply,
            attempt.prepared().plan.space_id.get(),
            || self.lock(),
            |space| space.apply_prepared_page_fault(attempt),
        );
        #[cfg(not(feature = "venuos-fault-metrics"))]
        self.lock().apply_prepared_page_fault(attempt)
    }
}

struct LeafLease<'a, 'fault> {
    prepared: &'fault PreparedPageFault,
    publication: Option<PreparedSlotPublication>,
    shared: &'a SharedAddrSpace,
    bit: u64,
    root: ax_memory_addr::PhysAddr,
}

impl Drop for LeafLease<'_, '_> {
    fn drop(&mut self) {
        if self.shared.active.fetch_and(!self.bit, Ordering::AcqRel) == self.bit {
            self.shared.drained.notify_all();
        }
    }
}

impl LeafLease<'_, '_> {
    fn apply(mut self) -> PageFaultApplyOutcome {
        let prepared = self.prepared;
        let publication = self
            .publication
            .take()
            .expect("lease owns its reserved slot");
        let plan = &prepared.plan;
        let deposit = prepared
            .map_deposit
            .as_ref()
            .expect("admitted leaf has a deposit");
        let owner = prepared
            .materialization
            .owner()
            .expect("admitted leaf has an owner");
        let flags = prepared
            .materialization
            .pte_flags()
            .expect("admitted leaf has PTE flags");
        let Ok(mut graph) = owner.page.reserve_slot_graph() else {
            return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
        };
        let installed = plan.operation.with_current_page_backing(
            &owner.page,
            #[cfg(feature = "venuos-fault-metrics")]
            None,
            || {
                let _local = crate::sync::PreemptIrqSaveGuard::new();
                owner
                    .page
                    .prepare_executable_mapping(owner.paddr, PAGE_SIZE_4K, flags);
                // SAFETY: this lease excludes ordinary page-table walks and structural
                // changes until Drop. Other leases own disjoint stripes and touch single
                // entries. The MmPin and prepared owner keep the MM and data page live.
                unsafe { deposit.install_existing_base_leaf(self.root) }
            },
        );
        let Ok(Some(undo)) = installed else {
            return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
        };
        let key = publication.key;
        let resident = publication.resident_delta;
        let receipt = self.shared.with_leaf_metadata(plan.space_id, |space| {
            space
                .apply_slot_publication_with(&plan.operation, publication, |slot| {
                    slot.publish_reserved(&mut graph)
                })
                .ok()?;
            // Disjoint leases may have committed since admission. Pick the receipt
            // epoch here; the lease still owns the original VA and unchanged hierarchy.
            let mut mutation = space.prepare_fresh_pte_mutation_range(key.va, PAGE_SIZE_4K);
            mutation.set_pte_delta(PteDelta {
                mapped: 1,
                ..PteDelta::default()
            });
            mutation.set_mapping_delta(MappingDelta {
                attached: 1,
                ..MappingDelta::default()
            });
            mutation.set_resident_delta(resident);
            Some(space.publish_fresh_base_faults(mutation))
        });
        match receipt {
            Some(Ok(MutationPublication::Complete)) => {
                return PageFaultApplyOutcome::Complete(FaultResult::Handled);
            }
            Some(
                Ok(MutationPublication::PendingTlb)
                | Err(CommitMutationError::PublishedPendingTlb(_)),
            ) => {
                // Fresh receipts have zero targets. Preserve any published state
                // if that invariant ever changes; a published PTE cannot be undone here.
                self.shared.space.lock().mutation_gate.mark_needs_repair();
                return PageFaultApplyOutcome::NeedsRepair(FaultResult::Retry);
            }
            Some(Err(CommitMutationError::Unpublished(_))) | None => {}
        }
        undo();
        let flushed = crate::mm::flush_tlb_range_sync(key.va, PAGE_SIZE_4K).is_ok();
        let mut space = self.shared.space.lock();
        if !flushed {
            // Keep the published slot or the pending backend owner until repair.
            space.mutation_gate.mark_needs_repair();
            return PageFaultApplyOutcome::NeedsRepair(FaultResult::Retry);
        }
        if receipt.is_some() {
            let Some(slot) = space.mapping_slots.get(&key) else {
                space.mutation_gate.mark_needs_repair();
                return PageFaultApplyOutcome::NeedsRepair(FaultResult::Retry);
            };
            if !slot.detach() {
                space.mutation_gate.mark_needs_repair();
                return PageFaultApplyOutcome::NeedsRepair(FaultResult::Retry);
            }
            space.mapping_slots.remove(&key);
            // Provider publication consumed this attempt's share.
            PageFaultApplyOutcome::Complete(FaultResult::Retry)
        } else {
            PageFaultApplyOutcome::Cancel(FaultResult::Retry)
        }
    }
}

impl PreparedPageFault {
    /// Reserve the owner of an empty base leaf before exposing its PTE.
    pub(in crate::mm::aspace) fn fresh_slot_publication(&self) -> Option<PreparedSlotPublication> {
        let owner = self.materialization.owner()?;
        if self.plan.preimage != FaultPteSnapshot::NotMapped
            || self.plan.swapped.is_some()
            || self.plan.range.size() != PAGE_SIZE_4K
            || self.map_deposit.is_none()
            || self.materialization.satisfied_pages() != 1
            || self.materialization.pte_flags().is_none()
            || owner.provider_publication != ProviderPublication::Pending
            || owner.transition != PteOwnerTransition::Installed
            || owner.page_size != PAGE_SIZE_4K
            || owner.va != self.plan.range.start
            || owner.paddr != owner.page.frame().paddr()
            || owner.page.frame().size() != PAGE_SIZE_4K
            || !matches!(owner.page.state(), PageState::Present | PageState::LazyFree)
        {
            return None;
        }
        let slot = MappingSlot::new_with_frame_offset(
            self.plan.operation.mapping_id(),
            self.plan.space_id,
            owner.va,
            PageOrder::BASE,
            owner.page.clone(),
            0,
            owner.resident_kind,
        )?;
        Some(PreparedSlotPublication {
            key: MappingSlotKey {
                space_id: self.plan.space_id,
                va: owner.va,
            },
            previous: None,
            replacement: Some(alloc::sync::Arc::new(slot)),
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

#[cfg(all(test, axtest))]
mod tests {
    use alloc::sync::Arc;

    use ax_memory_addr::VirtAddr;
    use ax_runtime::hal::{paging::MappingFlags, trap::PageFaultFlags};

    use super::*;
    use crate::mm::{MappingOperation, MmHandle};

    #[axtest::axtest]
    fn concurrent_empty_leaves_survive_a_disjoint_abort() {
        let start = VirtAddr::from_usize(0x4200_0000);
        let rights = MappingFlags::USER | MappingFlags::READ | MappingFlags::WRITE;
        let write = PageFaultFlags::USER | PageFaultFlags::WRITE;
        for table_offset in [0, 4 * 1024 * 1024] {
            let size = table_offset + 4 * PAGE_SIZE_4K;
            let space = Arc::new(SharedAddrSpace::new(
                AddrSpace::new_empty(start, size).unwrap(),
            ));
            let handle = MmHandle::from_arc(space.clone()).unwrap();
            let pin = handle.pin().unwrap();
            pin.set_transparent_huge_page_mode(crate::mm::TransparentHugePageMode::Disabled);
            space
                .lock()
                .map(
                    start,
                    size,
                    rights,
                    false,
                    MappingOperation::new_alloc(start, PAGE_SIZE_4K, "[leaf-install]"),
                )
                .unwrap();
            assert_eq!(
                pin.handle_page_fault_result(start, write),
                FaultResult::Handled
            );
            if table_offset != 0 {
                assert_eq!(
                    pin.handle_page_fault_result(start + table_offset, write),
                    FaultResult::Handled
                );
            }
            let old_root = pin.vma_map_snapshot();
            let before = space.lock().resident_page_counts();
            let plan = |va| {
                space
                    .lock()
                    .plan_page_fault(va, write, pin.transparent_huge_page_mode())
                    .unwrap()
            };
            let a = start + PAGE_SIZE_4K;
            let b = start + table_offset + 2 * PAGE_SIZE_4K;
            let first = AddrSpace::prepare_page_fault(plan(a)).unwrap();
            let other = AddrSpace::prepare_page_fault(plan(b)).unwrap();
            let lease = space.admit(&first).unwrap_or_else(|| {
                panic!(
                    "base leaf admission failed: offset={table_offset:#x}, preimage={:?}, \
                     deposit={:?}",
                    first.plan.preimage, first.map_deposit
                )
            });
            assert!(space.try_lock().is_none());
            assert!(space.admit(&first).is_none(), "same stripe admitted twice");
            let peer = space.clone();
            ax_std::thread::spawn(move || {
                let peer_lease = peer
                    .admit(&other)
                    .expect("disjoint leaf must make progress");
                assert!(matches!(
                    peer_lease.apply(),
                    PageFaultApplyOutcome::Complete(FaultResult::Handled)
                ));
            })
            .join()
            .unwrap();

            // Park a structural writer behind the remaining lease. An ordinary
            // operation may proceed only after rollback and its shootdown finish.
            let writer_space = space.clone();
            let writer = ax_std::thread::spawn(move || {
                let mut writer = writer_space.lock();
                assert!(writer.pt.query(a).is_err());
                assert!(writer.pt.query(b).unwrap().1.contains(MappingFlags::WRITE));
                assert_eq!(writer.resident_page_counts().anon, before.anon + 1);
                assert_eq!(writer.mapping_slots.len() as u64, before.anon + 1);
                assert!(writer.pending_tlb_requests().unwrap().is_empty());
                assert!(Arc::ptr_eq(&writer.vma_root, &old_root));
                writer
                    .protect(b, PAGE_SIZE_4K, rights - MappingFlags::WRITE)
                    .unwrap();
                let child = writer.try_clone().unwrap();
                child.lock().reset_uninstalled_for_loader().unwrap();
                writer.unmap(b, PAGE_SIZE_4K).unwrap();
            });
            while space.writers.load(Ordering::Acquire) == 0 {
                ax_std::thread::yield_now();
            }
            space
                .space
                .lock()
                .mutation_gate
                .fail_next_commit_before_publish();
            assert!(matches!(
                lease.apply(),
                PageFaultApplyOutcome::Complete(FaultResult::Retry)
            ));
            writer.join().unwrap();
            assert!(!space.lock().mutation_gate.needs_repair());
            drop(pin);
            handle.release_user_ref().unwrap().reclaim().unwrap();
        }
    }
}
