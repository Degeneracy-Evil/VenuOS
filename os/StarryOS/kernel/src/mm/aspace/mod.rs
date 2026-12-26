use alloc::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    vec::Vec,
};
use core::{fmt, sync::atomic::AtomicUsize};

use ax_fs_ng::file::CachedPagePin;
use ax_memory_addr::{
    MemoryAddr, PAGE_SIZE_4K, PageIter4K, PhysAddr, VirtAddr, VirtAddrRange, is_aligned_4k,
};
#[cfg(not(any(target_arch = "aarch64", target_arch = "loongarch64")))]
use ax_mm::RootEntryShare;
use ax_runtime::hal::{
    mem::phys_to_virt,
    paging::{
        DeferredPageTableFrames, FaultLeafProbe, InstalledHugeSplit, MappingFlags, PageTable,
        PageTableEntry, PageTableMapDeposit, PageTableMapPlan, PageTableMovePlan, PagingAllocator,
        PagingError,
    },
    trap::PageFaultFlags,
};
#[cfg(feature = "venuos-fault-metrics")]
use venuos_fault_metrics::{Stage, Timer};

use crate::{
    StarryError, StarryResult,
    config::USER_HEAP_BASE,
    mm::{ProcessVmStat, ProcessVmStatSnapshot, UserVirtualAddressLayout},
    sync::{LockdepMutexExt, Mutex, RawSpinLock, try_reserve_irq_vec},
};

fn complete_page_fault_with(
    handled: bool,
    vaddr: VirtAddr,
    update_mmu_cache: impl FnOnce(VirtAddr),
) -> bool {
    if handled {
        update_mmu_cache(vaddr);
    }
    handled
}

mod accounting;
mod swap;
pub(crate) use swap::{swap_free_bytes, swap_usage};
mod advice;
mod backend;
pub(crate) mod domain;
pub mod lifecycle;
pub(crate) mod mutation;
pub(crate) mod objects;
pub(crate) mod vma;

pub(crate) use self::domain::PageTableDomain;
// These are intentionally exported as the new ownership/transaction surface;
// they are consumed by the migration work as call sites leave the legacy
// `MappingOperation` facade.
pub use self::mutation::{
    AppliedMutation, EvictionResult, MappingDelta, MutationError, MutationGate, MutationReceipt,
    MutationState, PreparedMutation, PteDelta, PublishEvent, PublishedMutation,
    PublishedPendingTlb, QuarantineError, QuarantineFailure, ResidentDelta, TlbQuarantine,
    TlbRange, TlbRequest, VmaDelta,
};
use self::{
    accounting::ResidentWatermark,
    backend::{
        FaultFallback, FaultMaterialization, FaultPteSnapshot, MappingMutationContext,
        PopulateRequest, PreparedPteOwner, ProviderPublication, PteMaterialization,
        PteOwnerTransition,
    },
};
pub use self::{
    backend::*,
    lifecycle::*,
    objects::{
        EvictionError, EvictionLease, FrameLease, MappingGraphError, MappingSlot, MappingSlotKey,
        PageId, PageObject, PageState, RmapSet, SlotState, WritebackError, WritebackLease,
    },
    vma::*,
};

#[cfg(all(test, axtest))]
static MAPPING_GRAPH_SNAPSHOT_CALLS: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
enum MovedPageDestination {
    /// The destination PTE was empty and now names the source PageObject.
    SourceOwner,
    /// An eager target backend had already materialized the destination PTE.
    TargetOwner { slot_va: VirtAddr },
}

#[derive(Clone, Copy)]
struct MovedPage {
    src_va: VirtAddr,
    dst_va: VirtAddr,
    paddr: PhysAddr,
    page_size: usize,
    destination: MovedPageDestination,
}

enum PreparedMovedSlot {
    Relocate {
        source_key: MappingSlotKey,
        target_key: MappingSlotKey,
        source: Arc<MappingSlot>,
        replacement: Arc<MappingSlot>,
    },
    DetachSource {
        source_key: MappingSlotKey,
        target_key: MappingSlotKey,
        source: Arc<MappingSlot>,
    },
}
const CLONED_ADDR_SPACE_LOCK_SUBCLASS: u32 = 1;

#[derive(Clone, Copy)]
struct ForkParentPteProtection {
    va: VirtAddr,
    paddr: PhysAddr,
    page_size: usize,
    original_flags: MappingFlags,
    protected_flags: MappingFlags,
}

struct PreparedForkParentMutation {
    mutation: PreparedMutation,
    ptes: Vec<ForkParentPteProtection>,
    ranges: Vec<VirtAddrRange>,
}

impl PreparedForkParentMutation {
    /// Record the parent preimage during the COW backend's existing leaf walk.
    /// The MM guard spans both preparation and apply. No parent PTE is changed
    /// until every child mapping and every rollback record is ready.
    fn record(
        &mut self,
        range: VirtAddrRange,
        va: VirtAddr,
        page_size: usize,
        paddr: PhysAddr,
        original_flags: MappingFlags,
    ) -> StarryResult {
        if !original_flags.contains(MappingFlags::WRITE) {
            return Ok(());
        }
        // Leaf visits for a VMA are contiguous. Reserve a single shootdown
        // range on its first writable leaf, including cached leaves that the
        // child will refault instead of mapping.
        if self.ranges.last() != Some(&range) {
            self.ranges
                .try_reserve(1)
                .map_err(|_| StarryError::NoMemory)?;
            self.mutation
                .try_add_tlb_range(
                    TlbRange::new(range.start, range.size()).ok_or(StarryError::InvalidInput)?,
                )
                .map_err(|error| match error {
                    MutationError::ResourceExhausted => StarryError::NoMemory,
                    _ => StarryError::BadState,
                })?;
            self.ranges.push(range);
        }
        self.ptes
            .try_reserve(1)
            .map_err(|_| StarryError::NoMemory)?;
        self.ptes.push(ForkParentPteProtection {
            va,
            paddr,
            page_size,
            original_flags,
            protected_flags: original_flags - MappingFlags::WRITE,
        });
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ResidentPageCounts {
    pub anon: u64,
    pub file: u64,
    pub shmem: u64,
}

impl ResidentPageCounts {
    pub const fn total(self) -> u64 {
        self.anon
            .saturating_add(self.file)
            .saturating_add(self.shmem)
    }

    fn checked_delta_to(self, after: Self) -> StarryResult<ResidentDelta> {
        fn delta(before: u64, after: u64) -> StarryResult<i64> {
            let value = i128::from(after) - i128::from(before);
            i64::try_from(value).map_err(|_| StarryError::BadState)
        }

        Ok(ResidentDelta {
            anon: delta(self.anon, after.anon)?,
            file: delta(self.file, after.file)?,
            shmem: delta(self.shmem, after.shmem)?,
        })
    }

    fn checked_apply(&mut self, delta: ResidentDelta) -> StarryResult {
        fn apply(current: u64, delta: i64) -> StarryResult<u64> {
            if delta >= 0 {
                current
                    .checked_add(u64::try_from(delta).map_err(|_| StarryError::BadState)?)
                    .ok_or(StarryError::BadState)
            } else {
                current
                    .checked_sub(delta.unsigned_abs())
                    .ok_or(StarryError::BadState)
            }
        }

        self.anon = apply(self.anon, delta.anon)?;
        self.file = apply(self.file, delta.file)?;
        self.shmem = apply(self.shmem, delta.shmem)?;
        Ok(())
    }

    fn checked_add_pages(&mut self, kind: Option<RssKind>, pages: u64) -> StarryResult {
        let bucket = match kind {
            Some(RssKind::Anon) => &mut self.anon,
            Some(RssKind::File) => &mut self.file,
            Some(RssKind::Shmem) => &mut self.shmem,
            None => return Ok(()),
        };
        *bucket = bucket.checked_add(pages).ok_or(StarryError::BadState)?;
        Ok(())
    }

    fn checked_negated_delta(self) -> StarryResult<ResidentDelta> {
        Ok(ResidentDelta {
            anon: -i64::try_from(self.anon).map_err(|_| StarryError::BadState)?,
            file: -i64::try_from(self.file).map_err(|_| StarryError::BadState)?,
            shmem: -i64::try_from(self.shmem).map_err(|_| StarryError::BadState)?,
        })
    }

    fn checked_positive_delta(self) -> StarryResult<ResidentDelta> {
        Ok(ResidentDelta {
            anon: i64::try_from(self.anon).map_err(|_| StarryError::BadState)?,
            file: i64::try_from(self.file).map_err(|_| StarryError::BadState)?,
            shmem: i64::try_from(self.shmem).map_err(|_| StarryError::BadState)?,
        })
    }
}

impl ResidentDelta {
    fn for_pages(kind: Option<RssKind>, pages: i64) -> Self {
        match kind {
            Some(RssKind::Anon) => Self {
                anon: pages,
                ..Self::default()
            },
            Some(RssKind::File) => Self {
                file: pages,
                ..Self::default()
            },
            Some(RssKind::Shmem) => Self {
                shmem: pages,
                ..Self::default()
            },
            None => Self::default(),
        }
    }

    fn checked_add_assign(&mut self, other: Self) -> StarryResult {
        self.anon = self
            .anon
            .checked_add(other.anon)
            .ok_or(StarryError::BadState)?;
        self.file = self
            .file
            .checked_add(other.file)
            .ok_or(StarryError::BadState)?;
        self.shmem = self
            .shmem
            .checked_add(other.shmem)
            .ok_or(StarryError::BadState)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct PteOwnerPublication {
    satisfied_pages: usize,
    mapping_delta: MappingDelta,
    resident_delta: ResidentDelta,
}

struct PreparedSlotPublication {
    key: MappingSlotKey,
    previous: Option<Arc<MappingSlot>>,
    replacement: Option<Arc<MappingSlot>>,
    resident_kind: Option<RssKind>,
    provider_publication: ProviderPublication,
    mapping_delta: MappingDelta,
    resident_delta: ResidentDelta,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct MappingSlotFingerprint {
    key: MappingSlotKey,
    mapping: MappingId,
    page: PageId,
    page_order: PageOrder,
}

/// Pre-apply facts used to derive one receipt from the published mapping
/// graph.  This snapshot owns no page or frame reference; transaction
/// preimages retain the actual objects needed for rollback.
struct MappingGraphSnapshot {
    slots: Vec<MappingSlotFingerprint>,
    resident: ResidentPageCounts,
}

impl MappingGraphSnapshot {
    fn delta_to(&self, after: &Self) -> StarryResult<(MappingDelta, ResidentDelta)> {
        let mut before_index = 0usize;
        let mut after_index = 0usize;
        let mut attached = 0usize;
        let mut detached = 0usize;
        while before_index < self.slots.len() && after_index < after.slots.len() {
            match self.slots[before_index].cmp(&after.slots[after_index]) {
                core::cmp::Ordering::Less => {
                    detached = detached.checked_add(1).ok_or(StarryError::BadState)?;
                    before_index += 1;
                }
                core::cmp::Ordering::Equal => {
                    before_index += 1;
                    after_index += 1;
                }
                core::cmp::Ordering::Greater => {
                    attached = attached.checked_add(1).ok_or(StarryError::BadState)?;
                    after_index += 1;
                }
            }
        }
        detached = detached
            .checked_add(self.slots.len() - before_index)
            .ok_or(StarryError::BadState)?;
        attached = attached
            .checked_add(after.slots.len() - after_index)
            .ok_or(StarryError::BadState)?;
        Ok((
            MappingDelta {
                attached: u32::try_from(attached).map_err(|_| StarryError::BadState)?,
                detached: u32::try_from(detached).map_err(|_| StarryError::BadState)?,
            },
            self.resident.checked_delta_to(after.resident)?,
        ))
    }
}

/// Permission views carried by one mapping operation. Keeping current,
/// user-visible and maximum rights together prevents a caller from
/// accidentally treating a lowered permission as the immutable VM envelope.
#[derive(Debug, Clone, Copy)]
pub struct MappingPermissions {
    pub current: MappingFlags,
    pub reported: MappingFlags,
    pub maximum: MappingFlags,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct MappingPublication {
    replace: bool,
    optional_prefault: bool,
    populate_thp: bool,
    huge_page_advice: HugePageAdvice,
    lock_mode: VmaLockMode,
    advice_policy: VmaAdvicePolicy,
    memlock_limit: Option<MemlockLimit>,
}

/// Per-syscall view of Linux `RLIMIT_MEMLOCK` and `CAP_IPC_LOCK`.
///
/// The limit is only an authorization input. Charged pages are always derived
/// from the immutable VMA root, so rollback, split, merge and unmap cannot
/// leave a second counter out of sync.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MemlockLimit {
    page_limit: u64,
    bypass_limit: bool,
    may_lock: bool,
    exceeded_error: MemlockLimitError,
}

#[derive(Debug, Clone, Copy)]
enum MemlockLimitError {
    NoMemory,
    WouldBlock,
}

impl MemlockLimit {
    pub(crate) const fn for_mlock(byte_limit: u64, bypass_limit: bool) -> Self {
        Self {
            page_limit: byte_limit / PAGE_SIZE_4K as u64,
            bypass_limit,
            may_lock: byte_limit != 0 || bypass_limit,
            exceeded_error: MemlockLimitError::NoMemory,
        }
    }

    pub(crate) const fn for_mapping(byte_limit: u64, bypass_limit: bool) -> Self {
        Self {
            page_limit: byte_limit / PAGE_SIZE_4K as u64,
            bypass_limit,
            may_lock: byte_limit != 0 || bypass_limit,
            exceeded_error: MemlockLimitError::WouldBlock,
        }
    }

    pub(crate) const fn can_lock(self) -> bool {
        self.may_lock
    }

    fn validate(self, locked_pages: u64) -> StarryResult {
        if self.bypass_limit || locked_pages <= self.page_limit {
            return Ok(());
        }
        Err(match self.exceeded_error {
            MemlockLimitError::NoMemory => StarryError::NoMemory,
            MemlockLimitError::WouldBlock => StarryError::WouldBlock,
        })
    }
}

impl MappingPublication {
    const fn new(replace: bool) -> Self {
        Self {
            replace,
            optional_prefault: false,
            populate_thp: false,
            huge_page_advice: HugePageAdvice::Default,
            lock_mode: VmaLockMode::Unlocked,
            advice_policy: VmaAdvicePolicy::DEFAULT,
            memlock_limit: None,
        }
    }

    pub(crate) const fn mmap(
        replace: bool,
        lock_mode: VmaLockMode,
        memlock_limit: Option<MemlockLimit>,
    ) -> Self {
        Self {
            replace,
            optional_prefault: false,
            populate_thp: false,
            huge_page_advice: HugePageAdvice::Default,
            lock_mode,
            advice_policy: VmaAdvicePolicy::DEFAULT,
            memlock_limit,
        }
    }

    pub(crate) const fn with_grow_down(mut self, top: VirtAddr) -> Self {
        self.advice_policy.grow_down_top = Some(top);
        self
    }

    /// Use the process THP policy for a fresh, eagerly populated anonymous VMA.
    pub(crate) const fn with_populate_thp(mut self) -> Self {
        self.populate_thp = true;
        self
    }

    /// Tries eager allocation before the original lazy mapping transaction.
    /// Only an unpublished, fully rolled-back NoMemory failure can fall back.
    pub(crate) const fn with_optional_prefault(mut self) -> Self {
        self.optional_prefault = true;
        self
    }

    const fn mremap(
        replace: bool,
        huge_page_advice: HugePageAdvice,
        lock_mode: VmaLockMode,
        advice_policy: VmaAdvicePolicy,
        memlock_limit: Option<MemlockLimit>,
    ) -> Self {
        Self {
            replace,
            optional_prefault: false,
            populate_thp: false,
            huge_page_advice,
            lock_mode,
            advice_policy,
            memlock_limit,
        }
    }
}

/// Publication result of one address-space mutation.
///
/// A pending TLB acknowledgement is a published mutation: metadata and the
/// matching scalar state must remain visible while the receipt owns the
/// detached resources.  Keeping it distinct from an unpublished error avoids
/// reconstructing publication state by comparing epochs at syscall call sites.
pub(crate) enum AddressSpaceMutationOutcome {
    Complete,
    PublishedPendingTlb(StarryError),
}

impl AddressSpaceMutationOutcome {
    fn into_result(self) -> StarryResult {
        match self {
            Self::Complete => Ok(()),
            Self::PublishedPendingTlb(error) => Err(error),
        }
    }
}

/// Linux keeps `start_brk` and `brk` in `mm_struct`, under `mmap_lock`.
/// Keeping the equivalent values inside `AddrSpace` gives `CLONE_VM` one
/// shared fact and makes a forked MM receive a snapshot with its VMA tree.
#[derive(Debug, Clone, Copy)]
struct HeapState {
    start: usize,
    current: usize,
}

impl HeapState {
    const fn new(start: usize) -> Self {
        Self {
            start,
            current: start,
        }
    }
}

/// Linux `mm->start_data`/`mm->end_data` metadata for the main executable.
///
/// The ELF loader publishes this once while the MM is still unreachable.  It
/// is then copied with fork and read by both `brk` and procfs, preventing the
/// resource-limit calculation and its observable metadata from diverging.
#[derive(Debug, Clone, Copy, Default)]
struct ExecutableDataLayout {
    start: usize,
    end: usize,
}

impl ExecutableDataLayout {
    fn try_new(start: usize, end: usize) -> StarryResult<Self> {
        if start == 0 || end < start {
            return Err(StarryError::MalformedExecutable);
        }
        Ok(Self { start, end })
    }

    fn size(self) -> Option<usize> {
        self.end.checked_sub(self.start)
    }
}

fn checked_page_align_up(value: usize) -> StarryResult<usize> {
    value
        .checked_add(PAGE_SIZE_4K - 1)
        .map(|rounded| rounded & !(PAGE_SIZE_4K - 1))
        .ok_or(StarryError::InvalidInput)
}

struct ResidentLeafPreimage {
    va: VirtAddr,
    paddr: PhysAddr,
    page_size: usize,
    flags: MappingFlags,
    backend: MappingOperation,
    page: Arc<PageObject>,
    slot: Arc<MappingSlot>,
}

#[derive(Clone, Copy)]
struct OccupiedPteLeaf {
    range: VirtAddrRange,
    paddr: PhysAddr,
    flags: MappingFlags,
}

struct MappingPreimage {
    vma_root: Arc<VmaMap>,
    vm_stat: ProcessVmStatSnapshot,
    leaves: Vec<ResidentLeafPreimage>,
    swapped: Vec<(VirtAddr, Arc<swap::SwapPage>)>,
}

struct AppliedHugeSplit {
    installed: InstalledHugeSplit,
    old_slot: Arc<MappingSlot>,
    child_keys: Vec<MappingSlotKey>,
    child_slots: Vec<Arc<MappingSlot>>,
    previous_mapping_slots: BTreeMap<MappingSlotKey, Arc<MappingSlot>>,
}

#[derive(Clone, Copy)]
struct ProtectionLeafPreimage {
    va: VirtAddr,
    paddr: PhysAddr,
    page_size: usize,
    flags: MappingFlags,
}

/// Ownership retained after a PTE is detached and before its TLB receipt is
/// acknowledged.  Each vector has a distinct ownership role: backend clones
/// retain shared/device anchors, page objects retain anonymous frames, and
/// cache pins retain file frames whose PageObject lease is intentionally
/// non-owning.
#[derive(Default)]
struct RetiredMappingOwners {
    backends: Vec<MappingOperation>,
    pages: Vec<Arc<PageObject>>,
    cache_pins: Vec<CachedPagePin>,
    page_tables: Vec<DeferredPageTableFrames>,
    /// File or anonymous eviction frames retained until TLB acknowledgement.
    /// File pages additionally mark their EvictionLease resumable on release;
    /// anonymous pages only need the retained allocation ownership.
    deferred_evictions: Vec<Arc<PageObject>>,
}

impl RetiredMappingOwners {
    fn is_empty(&self) -> bool {
        self.backends.is_empty()
            && self.pages.is_empty()
            && self.cache_pins.is_empty()
            && self.page_tables.is_empty()
            && self.deferred_evictions.is_empty()
    }
}

struct RetiredMappingBatch {
    epoch: VmEpoch,
    owners: RetiredMappingOwners,
}

#[derive(Debug)]
enum CommitMutationError {
    /// The epoch/VMA root was not published.  A caller that retained an exact
    /// preimage may restore it and return the original error.
    Unpublished(StarryError),
    /// Publication already advanced the epoch and retained the receipt.  The
    /// visible mapping must not be rolled back while a remote CPU may still
    /// hold the preimage translation.
    PublishedPendingTlb(StarryError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MutationPublication {
    Complete,
    PendingTlb,
}

struct PageFaultPlan {
    base_epoch: VmEpoch,
    space_id: AddressSpaceId,
    vaddr: VirtAddr,
    range: VirtAddrRange,
    vma_flags: MappingFlags,
    access_flags: MappingFlags,
    // The immutable VMA keeps the original operation and its backing alive
    // outside the MM lock. Revalidate against the live tree before applying.
    entry: Arc<VmaEntry>,
    request: PopulateRequest,
    preimage: FaultPteSnapshot,
    map_plans: Option<PageFaultMapPlans>,
    /// Existing resident page captured during `plan_page_fault` when
    /// `preimage` is `Mapped`, avoiding secondary index lookups on COW faults.
    mapped_page: Option<Arc<PageObject>>,
    swapped: Option<Arc<swap::SwapPage>>,
}

struct PageFaultMapPlans {
    preferred: PageTableMapPlan,
    // Retain the original walk even when the huge-page allocation fails.
    fallback: Option<PageTableMapPlan>,
}

fn prepare_mapping_publication_mutation(
    gate: &MutationGate,
    space_id: AddressSpaceId,
    active_targets: &Arc<AtomicUsize>,
    start: VirtAddr,
    size: usize,
    replaces_existing: bool,
) -> PreparedMutation {
    // A non-replacing mmap publishes into a range whose current VMA and PTE
    // preimage are empty. It can use Linux's fresh-PTE fast path only if no
    // older shootdown for that VA is still pending. MAP_FIXED-style
    // replacement retains the live target source until commit so a CPU
    // activated during apply is still included in the shootdown receipt.
    let mut mutation = if replaces_existing {
        gate.begin_with_active_targets(space_id, active_targets.clone())
    } else {
        gate.begin_fresh_mapping(space_id)
    };
    if let Some(range) = TlbRange::new(start, size) {
        mutation.add_tlb_range(range);
    }
    mutation
}

struct PreparedPageFault {
    plan: PageFaultPlan,
    materialization: FaultMaterialization,
    map_deposit: Option<PageTableMapDeposit>,
}

impl PreparedPageFault {
    fn into_apply_attempt(self) -> PageFaultApplyAttempt {
        PageFaultApplyAttempt {
            prepared: Some(self),
            orphaned_map_deposit: None,
        }
    }

    fn cancel(self) -> StarryResult {
        self.plan
            .entry
            .operation()
            .cancel_prepared_fault_publication(self.materialization)
    }
}

/// Retains ownership of a prepared fault while the address-space lock is held.
///
/// Cancellation leaves the token populated so the caller can release backend
/// reservations after dropping the address-space lock. Successful publication
/// consumes it before returning, keeping the apply result small without adding
/// a heap allocation to every page fault.
struct PageFaultApplyAttempt {
    prepared: Option<PreparedPageFault>,
    /// An internally duplicated deposit is retained here so even a corrupted
    /// state never releases page-table frames below the address-space mutex.
    orphaned_map_deposit: Option<PageTableMapDeposit>,
}

impl PageFaultApplyAttempt {
    fn prepared(&self) -> &PreparedPageFault {
        self.prepared
            .as_ref()
            .expect("page-fault apply attempt must retain its prepared token")
    }

    fn prepared_mut(&mut self) -> &mut PreparedPageFault {
        self.prepared
            .as_mut()
            .expect("page-fault apply attempt must retain its prepared token")
    }

    fn cancel(self) -> StarryResult {
        let Self {
            prepared,
            orphaned_map_deposit,
        } = self;
        drop(orphaned_map_deposit);
        prepared
            .expect("cancelled page-fault apply attempt must retain its prepared token")
            .cancel()
    }

    /// Releases only the caller-side token after an indeterminate apply.
    ///
    /// A Pending backend publication remains the explicit quarantine owner:
    /// CowPageIndex retains the allocated PageObject and FilePageDomain retains
    /// both the PageObject and CachedPagePin. The map deposit, if any, is still
    /// unreachable and is deliberately dropped here after the address-space
    /// mutex and every PTE stripe have been released.
    fn release_to_repair_state(self) {
        debug_assert!(self.prepared.is_some());
        drop(self);
    }
}

// A pending shootdown may already be published. Keep the request inline
// so handing it to the lock-external flush path cannot fail under pressure.
enum PageFaultApplyOutcome {
    Complete(FaultResult),
    Cancel(FaultResult),
    NeedsRepair(FaultResult),
    /// No PTE or owner was published. Cancel the prepared candidate before
    /// servicing this older obligation, then plan the fault again.
    CancelPendingTlb {
        request: TlbRequest,
        targets: Arc<AtomicUsize>,
    },
    PendingTlb {
        request: TlbRequest,
        targets: Arc<AtomicUsize>,
    },
}

/// Result of revoking one file-cache reverse mapping.  A pending TLB result is
/// successful publication, not a rollback-safe error.  `NeedsRepair` likewise
/// keeps the page in Evicting so it cannot be reused from an unproved state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EvictMappingOutcome {
    Complete,
    PublishedPendingTlb,
    NeedsRepair,
}

/// The virtual memory address space.
pub struct AddrSpace {
    /// MCL_FUTURE belongs to this mm and is reset on fork and exec.
    pub(crate) future_lock: VmaLockMode,
    io_pins: Option<Arc<AtomicUsize>>,
    id: AddressSpaceId,
    /// Immutable ABI and hardware address limits captured at MM creation.
    layout: UserVirtualAddressLayout,
    /// The sole VMA metadata and executable-operation publication owner.
    /// Readers receive metadata-only snapshots; mutations path-copy a complete
    /// successor before any PTE apply phase begins.
    vma_root: Arc<VmaMap>,
    /// Heap boundaries owned by this MM and protected by the same lock as its
    /// VMA/PTE mutation.  This is the Rust equivalent of Linux `mm->start_brk`
    /// and `mm->brk`, not a process-side mirror.
    heap: HeapState,
    pub(crate) coredump_filter: u32,
    executable_data: ExecutableDataLayout,
    /// The main image remains write-protected until this MM is retired.
    executable_file: Option<Arc<ax_fs_ng::file::ExecutableFile>>,
    pt: PageTable,
    /// Fixed-order PTE/structure lock domains.  The page-table root remains a
    /// materialized view; ownership is carried by VMA/page records.
    pte_domain: PageTableDomain,
    /// Monotonic publication epoch for VMA/PTE mutations.
    mutation_gate: MutationGate,
    /// Lock-free scheduler view of the last published mutation epoch.  It is
    /// shared with `MmInner`; every commit updates it before returning so an
    /// activation cannot install a stale generation.
    published_epoch: Arc<core::sync::atomic::AtomicU64>,
    /// All VmX counters for this address space.  Maintained automatically by
    /// `map`, `unmap`, `clear`, and `try_clone`; never touch from outside mm/.
    pub vm_stat: ProcessVmStat,
    /// Current Linux RSS buckets. This value changes only when one published
    /// mutation receipt is committed; MappingSlot remains the corresponding
    /// installed-page ownership fact and rollback never touches these counters.
    resident_pages: ResidentPageCounts,
    resident_watermark: ResidentWatermark,
    /// Frames detached by a mutation remain here until every TLB obligation
    /// acknowledges the corresponding `(space_id, epoch)` request.
    tlb_quarantine: TlbQuarantine,
    /// Shared with the typed MM lifecycle object.  It is a materialized
    /// active-CPU mask used only to form shootdown targets; ownership remains
    /// in `MmInner`, and no lock is taken on the scheduler hot path.
    tlb_targets: Arc<AtomicUsize>,
    /// Authoritative per-address-space resident mapping records.  Legacy
    /// backends still perform the hardware write, then this index publishes
    /// the corresponding `MappingSlot`/rmap record in the same mutation path.
    mapping_slots: BTreeMap<MappingSlotKey, Arc<MappingSlot>>,
    /// Sticky flag indicating whether any `page_order > PageOrder::BASE` slot
    /// has been installed since the last clear. When `false`, base-page range
    /// checks need not scan the BTree predecessor for an overlapping huge slot.
    has_huge_mapping_slots: bool,
    swapped_pages: BTreeMap<VirtAddr, Arc<swap::SwapPage>>,
    swap_scan_cursor: Option<MappingSlotKey>,
    #[cfg(all(test, axtest))]
    fail_eviction_after_unmap: bool,
    #[cfg(all(test, axtest))]
    fail_restore_after_detach: bool,
    /// Mapping owners detached by published mutations.  A batch is removed
    /// only after the matching epoch's active-CPU shootdown completes.  An
    /// uncommitted mutation that entered NeedsRepair deliberately leaves its
    /// batch here, preventing teardown from fabricating a successful retire.
    retired_mapping_batches: RawSpinLock<Vec<RetiredMappingBatch>>,
}

pub(crate) struct IoPinCharge {
    counter: Arc<AtomicUsize>,
    count: usize,
}

impl Drop for IoPinCharge {
    fn drop(&mut self) {
        self.counter
            .fetch_sub(self.count, core::sync::atomic::Ordering::AcqRel);
    }
}

impl AddrSpace {
    /// Returns the address space base.
    pub const fn base(&self) -> VirtAddr {
        self.layout.range().start
    }

    /// Returns the address space end.
    pub const fn end(&self) -> VirtAddr {
        self.layout.task_size()
    }

    /// Returns the address space size.
    pub fn size(&self) -> usize {
        self.layout.range().size()
    }

    /// Returns the initial-stack ceiling captured by this MM.
    pub const fn stack_top(&self) -> VirtAddr {
        self.layout.stack_top()
    }

    /// Returns the immutable heap start recorded for `/proc/[pid]/stat` and
    /// resource-limit calculations.
    pub(crate) const fn heap_start(&self) -> usize {
        self.heap.start
    }

    /// Returns the current program break while the address-space lock is held.
    pub(crate) const fn heap_break(&self) -> usize {
        self.heap.current
    }

    /// Transfers the loader's exclusion lease to the address-space lifetime.
    pub(crate) fn set_executable_file(&mut self, file: ax_fs_ng::file::ExecutableFile) {
        self.executable_file = Some(Arc::new(file));
    }

    /// Ends file exclusion at last-user exit, separately from physical reclaim.
    /// Returned leases must be destroyed after releasing the MM metadata lock.
    fn take_file_accesses(
        &mut self,
    ) -> (
        Option<Arc<ax_fs_ng::file::ExecutableFile>>,
        Vec<Arc<ax_fs_ng::file::WriteAccess>>,
    ) {
        let mut writers = Vec::new();
        for entry in self.vma_root.iter_entries() {
            if let Some(access) = entry.operation().take_write_access() {
                writers.push(access);
            }
        }
        (self.executable_file.take(), writers)
    }

    /// Publishes the main executable's Linux `start_data`/`end_data` pair.
    /// This is only called for an unpublished loader-owned address space.
    pub(crate) fn set_executable_data_layout(&mut self, start: usize, end: usize) -> StarryResult {
        let layout = ExecutableDataLayout::try_new(start, end)?;
        if start < self.base().as_usize() || end > self.end().as_usize() {
            return Err(StarryError::MalformedExecutable);
        }
        self.executable_data = layout;
        Ok(())
    }

    pub(crate) const fn executable_data_bounds(&self) -> (usize, usize) {
        (self.executable_data.start, self.executable_data.end)
    }

    pub(crate) fn executable_data_size(&self) -> Option<usize> {
        self.executable_data.size()
    }

    /// Applies one Linux-style `brk` VMA change and publishes the scalar break
    /// under the same address-space lock.
    ///
    /// Unpublished mapping failures leave both values unchanged.  A mutation
    /// whose VMA/PTE epoch is already published also publishes `brk` before
    /// returning [`AddressSpaceMutationOutcome::PublishedPendingTlb`]; its
    /// retained receipt prevents reuse until shootdown acknowledgement.
    #[cfg(test)]
    pub(crate) fn resize_heap_break(
        &mut self,
        requested: usize,
        initial_mapping_end: usize,
    ) -> StarryResult<AddressSpaceMutationOutcome> {
        self.resize_heap_with_limit(requested, initial_mapping_end, None)
    }

    pub(crate) fn resize_heap_with_limit(
        &mut self,
        requested: usize,
        initial_mapping_end: usize,
        limit: Option<MemlockLimit>,
    ) -> StarryResult<AddressSpaceMutationOutcome> {
        let old_break = self.heap.current;
        let old_aligned = checked_page_align_up(old_break)?;
        let new_aligned = checked_page_align_up(requested)?;

        let outcome = if new_aligned > old_aligned {
            let map_start = initial_mapping_end.max(old_aligned);
            let map_size = new_aligned.saturating_sub(map_start);
            if map_size == 0 {
                AddressSpaceMutationOutcome::Complete
            } else {
                let start = VirtAddr::from(map_start);
                let flags = MappingFlags::READ | MappingFlags::WRITE | MappingFlags::USER;
                // Small allocator growth can publish one bounded batch rather
                // than paying a separate user fault and receipt for each page.
                const HEAP_PREFAULT_LIMIT: usize = if cfg!(feature = "venuos-heap-prefault-wide") {
                    1024 * 1024
                } else {
                    256 * 1024
                };
                let mode = self.future_lock;
                let extension = (cfg!(feature = "venuos-heap-extend") && !mode.is_locked())
                    .then(|| self.heap_extension_address(start, flags))
                    .flatten();
                let prefault = !mode.is_locked()
                    && cfg!(feature = "venuos-heap-prefault")
                    && map_size <= HEAP_PREFAULT_LIMIT
                    && extension.is_none();
                let map_heap = |aspace: &mut Self, populate| {
                    if let Some(address) = extension {
                        return aspace.extend_area_classified(address, map_size, None);
                    }
                    aspace.map_with_permissions_mode_classified(
                        start,
                        map_size,
                        MappingPermissions {
                            current: flags,
                            reported: flags,
                            maximum: flags,
                        },
                        populate || mode == VmaLockMode::Locked,
                        MappingOperation::new_alloc(start, PAGE_SIZE_4K, "[heap]"),
                        MappingPublication::mmap(
                            false,
                            mode,
                            if mode.is_locked() { limit } else { None },
                        ),
                    )
                };
                match map_heap(self, prefault) {
                    Err(StarryError::NoMemory)
                        if prefault && !self.mutation_gate.needs_repair() =>
                    {
                        // The failed unpublished transaction restored its VMA,
                        // PTE and ownership preimage. Optional prefetch pressure
                        // must still permit the original lazy-growth request.
                        map_heap(self, false)?
                    }
                    result => result?,
                }
            }
        } else if new_aligned < old_aligned {
            let unmap_start = initial_mapping_end.max(new_aligned);
            let unmap_size = old_aligned.saturating_sub(unmap_start);
            if unmap_size == 0 {
                AddressSpaceMutationOutcome::Complete
            } else {
                self.unmap_classified(VirtAddr::from(unmap_start), unmap_size)?
            }
        } else {
            AddressSpaceMutationOutcome::Complete
        };

        // Linux preserves the exact unaligned user request while VMA changes
        // use page-aligned boundaries.
        self.heap.current = requested;
        Ok(outcome)
    }

    /// Translates one materialized user address without exposing the page
    /// table implementation to callers.
    pub(crate) fn translate(&self, vaddr: VirtAddr) -> StarryResult<PhysAddr> {
        self.pt
            .query(vaddr)
            .map(|(paddr, ..)| paddr)
            .map_err(Into::into)
    }

    /// Returns the size of the resident leaf containing `vaddr`.
    ///
    /// Absence means the VMA is lazy or has been reclaimed; callers must use
    /// the immutable VMA snapshot to distinguish that from an invalid VA.
    pub(crate) fn resident_span(&self, vaddr: VirtAddr) -> Option<usize> {
        self.pt.query(vaddr).ok().map(|(_, _, size)| size)
    }

    /// Visit only resident, dumpable user pages. This walks the slot tree
    /// instead of iterating large sparse reservations at fatal signal time.
    pub(crate) fn for_each_dump_page(
        &self,
        mut visit: impl FnMut(VirtAddr, MappingFlags, VmaId) -> bool,
    ) {
        for slot in self.mapping_slots.values() {
            if slot.state() != SlotState::Present || slot.resident_kind().is_none() {
                continue;
            }
            let Some(vma) = self.vma_root.lookup_entry_ref(slot.va) else {
                continue;
            };
            let vma = vma.snapshot();
            if vma.advice_policy.dont_dump || !vma.flags().contains(MappingFlags::USER) {
                continue;
            }
            let kind = match *vma.group.source {
                MappingSource::Linear(_) => continue,
                MappingSource::External(_) => 1,
                MappingSource::Anonymous(_) => 0,
                MappingSource::File(source) if source.shared => 3,
                MappingSource::File(_) if slot.resident_kind() == Some(RssKind::Anon) => 0,
                MappingSource::File(_) => 2,
            };
            let Some(size) = PAGE_SIZE_4K.checked_shl(slot.page_order.get().into()) else {
                continue;
            };
            let bit = if size > PAGE_SIZE_4K && kind < 2 {
                kind + 5
            } else {
                kind
            };
            if self.coredump_filter & (1 << bit) == 0 {
                // Bit 4 includes the first file page only for ELF images.
                if kind != 2
                    || self.coredump_filter & 16 == 0
                    || slot.va != vma.start()
                    || vma.source_offset.get() != 0
                {
                    continue;
                }
                let mut magic = [0; 4];
                if self.read(slot.va, &mut magic).is_err() || magic != *b"\x7fELF" {
                    continue;
                }
                if !visit(slot.va, vma.reported_flags(), vma.id) {
                    break;
                }
                continue;
            }
            for delta in
                (0..size.min(vma.end().as_usize() - slot.va.as_usize())).step_by(PAGE_SIZE_4K)
            {
                if !visit(slot.va + delta, vma.reported_flags(), vma.id) {
                    return;
                }
            }
        }
    }

    pub(crate) fn read_dump_page(&self, va: VirtAddr, id: VmaId, data: &mut [u8]) -> bool {
        if !self
            .vma_root
            .lookup_entry_ref(va)
            .is_some_and(|v| v.snapshot().id == id && !v.snapshot().advice_policy.dont_dump)
        {
            return false;
        }
        self.read(va, data).is_ok()
    }

    /// Snapshot the mapped, anonymous and THP bits for resident RAM only.
    pub(crate) fn collect_page_flags(&self, first: usize, flags: &mut [u64]) {
        let end = first.saturating_add(flags.len());
        for slot in self.mapping_slots.values() {
            if slot.state() != SlotState::Present {
                continue;
            }
            let (Some(base), Some(kind)) = (slot.mapped_paddr(), slot.resident_kind()) else {
                continue;
            };
            let start = base.as_usize() / PAGE_SIZE_4K;
            let Some(pages) = 1usize.checked_shl(slot.page_order.get().into()) else {
                continue;
            };
            let lo = first.max(start);
            let hi = end.min(start.saturating_add(pages));
            if lo >= hi {
                continue;
            }
            let mut bits = (1u64 << 11) | (1 << 3);
            if matches!(kind, RssKind::Anon) {
                bits |= 1 << 12;
            }
            if pages > 1 && matches!(kind, RssKind::Anon) {
                bits |= 1 << 22;
            }
            for word in &mut flags[lo - first..hi - first] {
                *word |= bits;
            }
        }
    }

    /// Read-only Linux pagemap view. Never faults in memory or reveals
    /// device mappings. The caller gates disclosure of physical frames.
    pub(crate) fn pagemap_entry(&self, va: VirtAddr, reveal_frame: bool) -> u64 {
        let key = MappingSlotKey {
            space_id: self.id,
            va,
        };
        let Some((_, slot)) = self.mapping_slots.range(..=key).next_back() else {
            return 0;
        };
        let Some(bytes) = PAGE_SIZE_4K.checked_shl(slot.page_order.get().into()) else {
            return 0;
        };
        let offset = va.as_usize().saturating_sub(slot.va.as_usize());
        if offset >= bytes || slot.state() != SlotState::Present {
            return 0;
        }
        let mut value = 1u64 << 63;
        if matches!(slot.resident_kind(), Some(RssKind::File | RssKind::Shmem)) {
            value |= 1u64 << 61;
        }
        if slot.page.mapping_refs() == 1 {
            value |= 1u64 << 56;
        }
        if reveal_frame
            && slot.resident_kind().is_some()
            && let Some(base) = slot.mapped_paddr()
        {
            value |= ((base.as_usize() + offset) / PAGE_SIZE_4K) as u64 & ((1 << 55) - 1);
        }
        value
    }

    /// Returns resident bytes from an address to its owning leaf's end,
    /// including permissionless leaves. This is a residency snapshot, not an
    /// access capability; callers must validate VMA coverage separately.
    pub(crate) fn resident_bytes_from(&self, vaddr: VirtAddr) -> Option<usize> {
        let key = MappingSlotKey {
            space_id: self.id,
            va: vaddr,
        };
        let (_, slot) = self.mapping_slots.range(..=key).next_back()?;
        if slot.state() != SlotState::Present {
            return None;
        }
        let bytes = PAGE_SIZE_4K.checked_shl(slot.page_order.get().into())?;
        let end = slot.va.checked_add(bytes)?;
        (vaddr >= slot.va && vaddr < end).then(|| end.as_usize() - vaddr.as_usize())
    }

    /// Iterates only MappingSlots that can overlap `range`.
    ///
    /// A huge leaf may begin before `range.start`, so the ordered walk includes
    /// the immediate predecessor before visiting keys whose start lies inside
    /// the range. No earlier slot can overlap because published slots within
    /// one address space never overlap each other.
    fn mapping_slots_overlapping(
        &self,
        range: VirtAddrRange,
    ) -> impl Iterator<Item = (&MappingSlotKey, &Arc<MappingSlot>)> {
        let start = MappingSlotKey {
            space_id: self.id,
            va: range.start,
        };
        let end = MappingSlotKey {
            space_id: self.id,
            va: range.end,
        };
        let predecessor = self.has_huge_mapping_slots.then(|| {
            self.mapping_slots
                .range(..start)
                .next_back()
                .filter(move |(key, slot)| key.space_id == self.id && slot.overlaps(range))
        }).flatten();
        let inside = self
            .mapping_slots
            .range(start..end)
            .filter(move |(key, slot)| key.space_id == self.id && slot.overlaps(range));
        predecessor.into_iter().chain(inside)
    }

    fn mapping_slot_summary(
        &self,
        range: VirtAddrRange,
    ) -> StarryResult<(usize, usize, ResidentPageCounts)> {
        let mut slots = 0usize;
        let mut materialized_pages = 0usize;
        let mut resident = ResidentPageCounts::default();
        for (_, slot) in self.mapping_slots_overlapping(range) {
            if slot.state() != SlotState::Present {
                return Err(StarryError::BadState);
            }
            let pages = 1usize
                .checked_shl(slot.page_order.get().into())
                .ok_or(StarryError::BadState)?;
            slots = slots.checked_add(1).ok_or(StarryError::BadState)?;
            materialized_pages = materialized_pages
                .checked_add(pages)
                .ok_or(StarryError::BadState)?;
            resident.checked_add_pages(
                slot.resident_kind(),
                u64::try_from(pages).map_err(|_| StarryError::BadState)?,
            )?;
        }
        Ok((slots, materialized_pages, resident))
    }

    fn resident_counts_from_all_slots(&self) -> StarryResult<ResidentPageCounts> {
        let mut resident = ResidentPageCounts::default();
        for slot in self.mapping_slots.values() {
            if slot.state() != SlotState::Present {
                return Err(StarryError::BadState);
            }
            let pages = 1u64
                .checked_shl(slot.page_order.get().into())
                .ok_or(StarryError::BadState)?;
            resident.checked_add_pages(slot.resident_kind(), pages)?;
        }
        Ok(resident)
    }

    /// Returns occupied page-table leaves overlapping any requested range.
    ///
    /// This includes retained non-present leaves: protection may remove
    /// hardware access without releasing the PTE's frame ownership. Walking
    /// allocated page-table frames keeps sparse transactions proportional to
    /// materialized state instead of the virtual address span.
    fn occupied_pte_leaves_overlapping(
        &self,
        ranges: &[VirtAddrRange],
    ) -> StarryResult<Vec<OccupiedPteLeaf>> {
        let mut leaves = Vec::new();
        self.visit_occupied_pte_leaves(ranges, |leaf| {
            leaves.try_reserve(1).map_err(|_| StarryError::NoMemory)?;
            leaves.push(leaf);
            Ok(())
        })?;
        Ok(leaves)
    }

    fn visit_occupied_pte_leaves(
        &self,
        ranges: &[VirtAddrRange],
        mut visit: impl FnMut(OccupiedPteLeaf) -> StarryResult,
    ) -> StarryResult {
        for range in ranges {
            for entry in self.pt.walk_occupied_range(range.start, range.end) {
                let leaf_start = entry.vaddr;
                let page_size = self
                    .pt
                    .mapping_size_for_level(entry.level)
                    .ok_or(StarryError::BadState)?;
                let leaf_end = leaf_start
                    .checked_add(page_size)
                    .ok_or(StarryError::BadState)?;
                if leaf_start >= range.end || leaf_end <= range.start {
                    continue;
                }
                if leaf_start < range.start || leaf_end > range.end {
                    return Err(StarryError::OperationNotSupported);
                }
                let is_directory_level = entry.level > 1;
                visit(OccupiedPteLeaf {
                    range: VirtAddrRange::new(leaf_start, leaf_end),
                    paddr: entry.pte.paddr(is_directory_level),
                    flags: entry.pte.config(is_directory_level),
                })?;
            }
        }
        Ok(())
    }

    /// Retains the published ownership records matching the occupied PTE
    /// leaves in the requested ranges. Both directions are verified so neither
    /// a PTE without a MappingSlot nor a Present slot without a PTE can enter a
    /// transaction preimage.
    fn materialized_slots_overlapping(
        &self,
        ranges: &[VirtAddrRange],
    ) -> StarryResult<Vec<(MappingSlotKey, Arc<MappingSlot>, OccupiedPteLeaf)>> {
        let leaves = self.occupied_pte_leaves_overlapping(ranges)?;
        let mut slots = Vec::new();
        slots
            .try_reserve(leaves.len())
            .map_err(|_| StarryError::NoMemory)?;
        for leaf in leaves {
            let key = MappingSlotKey {
                space_id: self.id,
                va: leaf.range.start,
            };
            let slot = self
                .mapping_slots
                .get(&key)
                .cloned()
                .ok_or(StarryError::BadState)?;
            let expected_size = PAGE_SIZE_4K
                .checked_shl(slot.page_order.get().into())
                .ok_or(StarryError::BadState)?;
            if slot.state() != SlotState::Present
                || slot.mm_id != self.id
                || slot.va != key.va
                || expected_size != leaf.range.size()
                || slot.mapped_paddr() != Some(leaf.paddr)
            {
                return Err(StarryError::BadState);
            }
            slots.push((key, slot, leaf));
        }
        let overlapping_slots = ranges
            .iter()
            .map(|range| self.mapping_slots_overlapping(*range).count())
            .sum::<usize>();
        if overlapping_slots != slots.len() {
            return Err(StarryError::BadState);
        }
        Ok(slots)
    }

    /// Rejects an operation that would carve only part of a materialized
    /// huge-page leaf.  Until the typed THP split receipt is wired through all
    /// four architectures, moving or replacing such a leaf must fail before
    /// either source or destination metadata changes.
    pub(crate) fn validate_materialized_leaf_boundaries(
        &self,
        start: VirtAddr,
        size: usize,
    ) -> StarryResult {
        self.validate_region(start, size)?;
        let range =
            VirtAddrRange::try_from_start_size(start, size).ok_or(StarryError::InvalidInput)?;
        for (key, slot, leaf) in self.materialized_slots_overlapping(&[range])? {
            let page_size = leaf.range.size();
            let leaf_end = slot
                .va
                .checked_add(page_size)
                .ok_or(StarryError::BadState)?;
            if slot.va < range.start || leaf_end > range.end {
                return Err(StarryError::OperationNotSupported);
            }
            if key.va != slot.va
                || slot.mm_id != self.id
                || slot.state() != SlotState::Present
                || slot.mapped_paddr() != Some(leaf.paddr)
            {
                return Err(StarryError::BadState);
            }
        }
        Ok(())
    }

    /// Splits only huge leaves crossed by a mutation boundary.  Allocation of
    /// child MappingSlots and the replacement BTreeMap happens before the PTE
    /// stripe is acquired; apply itself consumes the leaf's deposited table and
    /// publishes one rmap/refcount cardinality change.
    fn apply_partial_huge_splits(
        &mut self,
        range: VirtAddrRange,
    ) -> StarryResult<Vec<AppliedHugeSplit>> {
        if range.start == range.end {
            return Ok(Vec::new());
        }
        // Published slots do not overlap. Only the immediate predecessor of
        // each boundary can straddle it; interior leaves need no split.
        let mut candidates: [Option<(MappingSlotKey, Arc<MappingSlot>)>; 2] = [None, None];
        for (index, boundary) in [range.start, range.end].into_iter().enumerate() {
            let boundary_key = MappingSlotKey {
                space_id: self.id,
                va: boundary,
            };
            let Some((key, slot)) = self.mapping_slots.range(..boundary_key).next_back() else {
                continue;
            };
            if key.space_id != self.id || slot.page_order == PageOrder::BASE {
                continue;
            }
            let slot_size = PAGE_SIZE_4K
                .checked_shl(slot.page_order.get().into())
                .ok_or(StarryError::BadState)?;
            let slot_end = slot
                .va
                .checked_add(slot_size)
                .ok_or(StarryError::BadState)?;
            if boundary >= slot_end {
                continue;
            }
            // Both boundaries can lie inside the same leaf.
            if index == 1
                && candidates[0]
                    .as_ref()
                    .is_some_and(|(first, _)| first == key)
            {
                continue;
            }
            candidates[index] = Some((*key, slot.clone()));
        }

        let mut applied = Vec::new();
        applied
            .try_reserve(candidates.iter().flatten().count())
            .map_err(|_| StarryError::NoMemory)?;
        for (key, slot) in candidates.into_iter().flatten() {
            match self.apply_one_partial_huge_split(key, slot) {
                Ok(split) => applied.push(split),
                Err(error) => {
                    if !self.rollback_applied_huge_splits(applied) {
                        self.mutation_gate.mark_needs_repair();
                        return Err(StarryError::BadState);
                    }
                    return Err(error);
                }
            }
        }
        Ok(applied)
    }

    /// Applies boundary splits for several already-validated, disjoint
    /// mutation ranges.  Earlier ranges are rolled back if a later range
    /// cannot consume its deposit, so callers either receive every split
    /// receipt or observe the original huge-leaf graph.
    fn apply_partial_huge_splits_for_ranges(
        &mut self,
        ranges: &[VirtAddrRange],
    ) -> StarryResult<Vec<AppliedHugeSplit>> {
        let capacity = ranges.len().checked_mul(2).ok_or(StarryError::NoMemory)?;
        let mut applied = Vec::new();
        applied
            .try_reserve_exact(capacity)
            .map_err(|_| StarryError::NoMemory)?;
        for range in ranges {
            match self.apply_partial_huge_splits(*range) {
                Ok(mut splits) => applied.append(&mut splits),
                Err(error) => {
                    if !self.rollback_applied_huge_splits(applied) {
                        self.mutation_gate.mark_needs_repair();
                        return Err(StarryError::BadState);
                    }
                    return Err(error);
                }
            }
        }
        Ok(applied)
    }

    fn apply_one_partial_huge_split(
        &mut self,
        old_key: MappingSlotKey,
        old_slot: Arc<MappingSlot>,
    ) -> StarryResult<AppliedHugeSplit> {
        // Starry's first THP implementation is order-9.  A larger block needs
        // another deposited level and must not be represented as 4 KiB slots.
        if old_slot.page_order != PageOrder::new(9)
            || old_slot.state() != SlotState::Present
            || !self
                .mapping_slots
                .get(&old_key)
                .is_some_and(|slot| Arc::ptr_eq(slot, &old_slot))
        {
            return Err(StarryError::OperationNotSupported);
        }
        let block_size = PAGE_SIZE_4K
            .checked_shl(old_slot.page_order.get().into())
            .ok_or(StarryError::BadState)?;
        let block_range = VirtAddrRange::try_from_start_size(old_slot.va, block_size)
            .ok_or(StarryError::BadState)?;
        let (mapped_paddr, mapped_config, mapped_size) = self.pt.query(old_slot.va)?;
        if old_slot.mapped_paddr() != Some(mapped_paddr)
            || mapped_size != block_size
            || old_slot.page.frame().size() < block_size
        {
            return Err(StarryError::BadState);
        }

        let child_count = block_size / PAGE_SIZE_4K;
        let mut child_keys = Vec::new();
        let mut child_slots = Vec::new();
        child_keys
            .try_reserve_exact(child_count)
            .map_err(|_| StarryError::NoMemory)?;
        child_slots
            .try_reserve_exact(child_count)
            .map_err(|_| StarryError::NoMemory)?;
        for index in 0..child_count {
            let offset = index
                .checked_mul(PAGE_SIZE_4K)
                .ok_or(StarryError::BadState)?;
            let va = old_slot
                .va
                .checked_add(offset)
                .ok_or(StarryError::BadState)?;
            let key = MappingSlotKey {
                space_id: self.id,
                va,
            };
            let child = MappingSlot::new_with_frame_offset(
                old_slot.mapping,
                self.id,
                va,
                PageOrder::BASE,
                old_slot.page.clone(),
                old_slot
                    .frame_offset()
                    .checked_add(offset)
                    .ok_or(StarryError::BadState)?,
                old_slot.resident_kind(),
            )
            .ok_or(StarryError::BadState)?;
            child_keys.push(key);
            child_slots.push(Arc::new(child));
        }

        // Build the published slot root before touching the materialized page
        // table. BTreeMap has no fallible reserve API on this toolchain.
        let mut next_mapping_slots = self.mapping_slots.clone();
        let removed = next_mapping_slots
            .remove(&old_key)
            .ok_or(StarryError::BadState)?;
        if !Arc::ptr_eq(&removed, &old_slot) {
            return Err(StarryError::BadState);
        }
        for (key, slot) in child_keys.iter().copied().zip(child_slots.iter().cloned()) {
            if next_mapping_slots.insert(key, slot).is_some() {
                return Err(StarryError::BadState);
            }
        }

        // THP split grows one rmap entry into 512. Reserve any replacement
        // backing store and claim capacity before taking the PTE stripe; apply
        // below only changes keys under the IRQ-saving graph lock.
        let old_keys = [old_key];
        let mut graph_reservation = old_slot
            .page
            .prepare_mapping_graph_replace(&old_keys, &child_keys)
            .map_err(|error| match error {
                MappingGraphError::ResourceExhausted | MappingGraphError::RefOverflow => {
                    StarryError::NoMemory
                }
                _ => StarryError::BadState,
            })?;

        let mut deposit = old_slot
            .take_huge_split_deposit()
            .ok_or(StarryError::BadState)?;
        if deposit.requires_tlb_confirmation() {
            if ax_runtime::hal::cache::flush_tlb_range_all_cpus(
                block_range.start,
                block_range.size(),
            )
            .is_err()
            {
                if old_slot.restore_huge_split_deposit(deposit).is_err() {
                    self.mutation_gate.mark_needs_repair();
                }
                return Err(StarryError::BadState);
            }
            // SAFETY: the all-ready-CPU shootdown completed before taking the
            // IRQ-saving PTE stripe. CPUs joining later flush on publication.
            unsafe { deposit.confirm_tlb_retirement() };
        }
        let mutation_gate = &self.mutation_gate;
        let pte_domain = &self.pte_domain;
        let pt = &mut self.pt;
        let stripe = pte_domain.lock_range(block_range);
        // A fork or full-leaf mprotect can change permissions in place
        // without replacing this slot or its reserved child table. Recheck
        // the observed permissions and inherit them in all child PTEs.
        let installed = match pt.try_split_huge_page_with_config(deposit, mapped_config) {
            Ok(installed) => installed,
            Err(failure) => {
                let (error, deposit) = failure.into_parts();
                match old_slot.restore_huge_split_deposit(deposit) {
                    Ok(()) => {
                        drop(stripe);
                        drop(graph_reservation);
                        return Err(error.into());
                    }
                    Err(orphaned) => {
                        // The detached table is unreachable, but releasing its
                        // frame while IRQs are disabled would nest the global
                        // allocator below the PTE stripe.
                        drop(stripe);
                        drop(graph_reservation);
                        drop(orphaned);
                        mutation_gate.mark_needs_repair();
                        return Err(StarryError::BadState);
                    }
                }
            }
        };

        if let Err(graph_error) = old_slot.page.replace_mapping_graph_reserved(
            &old_keys,
            &child_keys,
            &mut graph_reservation,
        ) {
            let restored = pt.restore_huge_split(installed);
            match restored {
                Ok(deposit) => match old_slot.restore_huge_split_deposit(deposit) {
                    Ok(()) => {
                        drop(stripe);
                        drop(graph_reservation);
                        return Err(match graph_error {
                            MappingGraphError::ResourceExhausted
                            | MappingGraphError::RefOverflow => StarryError::NoMemory,
                            _ => StarryError::BadState,
                        });
                    }
                    Err(orphaned) => {
                        drop(stripe);
                        drop(graph_reservation);
                        drop(orphaned);
                    }
                },
                Err(_) => {
                    drop(stripe);
                    drop(graph_reservation);
                }
            }
            mutation_gate.mark_needs_repair();
            return Err(StarryError::BadState);
        }

        let mut published_children = 0usize;
        for child in &child_slots {
            if !child.publish_after_graph_replace() {
                break;
            }
            published_children += 1;
        }
        let old_detached =
            published_children == child_slots.len() && old_slot.detach_after_graph_replace();
        if !old_detached {
            for child in child_slots[..published_children].iter().rev() {
                let _ = child.reserve_after_graph_replace();
            }
            let graph_restored = old_slot
                .page
                .replace_mapping_graph_reserved(&child_keys, &old_keys, &mut graph_reservation)
                .is_ok();
            let restored = pt.restore_huge_split(installed);
            let (deposit_restored, orphaned) = match restored {
                Ok(deposit) => match old_slot.restore_huge_split_deposit(deposit) {
                    Ok(()) => (true, None),
                    Err(orphaned) => (false, Some(orphaned)),
                },
                Err(_) => (false, None),
            };
            drop(stripe);
            drop(graph_reservation);
            drop(orphaned);
            if graph_restored && deposit_restored {
                return Err(StarryError::BadState);
            }
            mutation_gate.mark_needs_repair();
            return Err(StarryError::BadState);
        }

        drop(stripe);
        drop(graph_reservation);
        let previous_mapping_slots =
            core::mem::replace(&mut self.mapping_slots, next_mapping_slots);
        Ok(AppliedHugeSplit {
            installed,
            old_slot,
            child_keys,
            child_slots,
            previous_mapping_slots,
        })
    }

    fn rollback_applied_huge_splits(&mut self, mut splits: Vec<AppliedHugeSplit>) -> bool {
        while let Some(split) = splits.pop() {
            let block_range = VirtAddrRange::try_from_start_size(
                split.installed.block_vaddr(),
                split.installed.block_size(),
            );
            let Some(block_range) = block_range else {
                return false;
            };
            let old_key = MappingSlotKey {
                space_id: self.id,
                va: split.old_slot.va,
            };
            let old_keys = [old_key];
            let mut graph_reservation = match split
                .old_slot
                .page
                .prepare_mapping_graph_replace(&split.child_keys, &old_keys)
            {
                Ok(reservation) => reservation,
                Err(_) => return false,
            };
            let pte_domain = &self.pte_domain;
            let pt = &mut self.pt;
            let stripe = pte_domain.lock_range(block_range);
            let Ok(deposit) = pt.restore_huge_split(split.installed) else {
                drop(stripe);
                drop(graph_reservation);
                return false;
            };
            if split
                .old_slot
                .page
                .replace_mapping_graph_reserved(
                    &split.child_keys,
                    &old_keys,
                    &mut graph_reservation,
                )
                .is_err()
            {
                let orphaned = split.old_slot.restore_huge_split_deposit(deposit).err();
                drop(stripe);
                drop(graph_reservation);
                drop(orphaned);
                return false;
            }
            let slots_restored = !split
                .child_slots
                .iter()
                .any(|slot| !slot.detach_after_graph_replace())
                && split.old_slot.restore_after_graph_replace();
            let orphaned = split.old_slot.restore_huge_split_deposit(deposit).err();
            let deposit_restored = orphaned.is_none();
            drop(stripe);
            drop(graph_reservation);
            drop(orphaned);
            if !slots_restored || !deposit_restored {
                return false;
            }
            self.mapping_slots = split.previous_mapping_slots;
        }
        true
    }

    fn capture_protection_leaf_preimage(
        &self,
        range: VirtAddrRange,
    ) -> StarryResult<Vec<ProtectionLeafPreimage>> {
        let occupied = self.occupied_pte_leaves_overlapping(&[range])?;
        let mut leaves = Vec::new();
        leaves
            .try_reserve(occupied.len())
            .map_err(|_| StarryError::NoMemory)?;
        for leaf in occupied {
            leaves.push(ProtectionLeafPreimage {
                va: leaf.range.start,
                paddr: leaf.paddr,
                page_size: leaf.range.size(),
                flags: leaf.flags,
            });
        }
        Ok(leaves)
    }

    fn restore_protection_leaf_preimage(&mut self, leaves: &[ProtectionLeafPreimage]) -> bool {
        for leaf in leaves.iter().rev() {
            let Ok((paddr, _, page_size)) = self.pt.query(leaf.va) else {
                return false;
            };
            if paddr != leaf.paddr || page_size != leaf.page_size {
                return false;
            }
            if self.pt.protect_page(leaf.va, leaf.flags) != Ok(leaf.page_size) {
                return false;
            }
        }
        true
    }

    fn abort_unpublished_protection(
        &mut self,
        vma_root: Arc<VmaMap>,
        vm_stat: ProcessVmStatSnapshot,
        leaves: &[ProtectionLeafPreimage],
        splits: Vec<AppliedHugeSplit>,
        original_error: StarryError,
    ) -> StarryResult {
        let ptes_restored = self.restore_protection_leaf_preimage(leaves);
        self.vma_root = vma_root;
        self.vm_stat.restore(vm_stat);
        let splits_restored = self.rollback_applied_huge_splits(splits);
        if ptes_restored && splits_restored {
            self.mutation_gate.clear_repair();
            Err(original_error)
        } else {
            self.mutation_gate.mark_needs_repair();
            Err(StarryError::BadState)
        }
    }

    /// Installs the kernel root entries required by architectures that share a
    /// single hardware root between kernel and userspace.
    ///
    /// This intent-specific operation deliberately does not expose a mutable
    /// page-table reference to callers.
    ///
    /// # Safety
    ///
    /// `source` and every shared intermediate node must outlive this address
    /// space, and the capability's range must not overlap its user-owned range.
    #[cfg(not(any(target_arch = "aarch64", target_arch = "loongarch64")))]
    pub(crate) unsafe fn share_kernel_root_entries_from(
        &mut self,
        source: RootEntryShare<'_>,
    ) -> Result<(), PagingError> {
        // SAFETY: the caller provides the lifetime and non-overlap proof stated
        // by this method's contract.
        unsafe { source.install_into(&mut self.pt) }
    }

    /// Returns the materialized hardware root for lifecycle publication.
    const fn materialized_root(&self) -> PhysAddr {
        self.pt.root_paddr()
    }

    /// Checks if the address space contains the given address range.
    pub fn contains_range(&self, start: VirtAddr, size: usize) -> bool {
        let Some(range) = VirtAddrRange::try_from_start_size(start, size) else {
            return false;
        };
        range.start >= self.base() && range.end <= self.end()
    }

    /// Creates a new empty address space.
    pub fn new_empty(base: VirtAddr, size: usize) -> StarryResult<Self> {
        Self::new_with_layout(UserVirtualAddressLayout::from_range(base, size)?)
    }

    /// Creates a user MM from one already validated immutable layout.
    pub(crate) fn new_user(layout: UserVirtualAddressLayout) -> StarryResult<Self> {
        Self::new_with_layout(layout)
    }

    fn new_with_layout(layout: UserVirtualAddressLayout) -> StarryResult<Self> {
        Ok(Self {
            id: AddressSpaceId::allocate(),
            layout,
            future_lock: VmaLockMode::Unlocked,
            io_pins: None,
            vma_root: Arc::new(VmaMap::default()),
            heap: HeapState::new(USER_HEAP_BASE),
            coredump_filter: 0x33,
            executable_data: ExecutableDataLayout::default(),
            executable_file: None,
            pt: PageTable::new(PagingAllocator).map_err(|_| StarryError::NoMemory)?,
            pte_domain: PageTableDomain::new(),
            mutation_gate: MutationGate::new(),
            published_epoch: Arc::new(core::sync::atomic::AtomicU64::new(0)),
            vm_stat: ProcessVmStat::new(),
            resident_pages: ResidentPageCounts::default(),
            resident_watermark: ResidentWatermark::new(),
            tlb_quarantine: TlbQuarantine::default(),
            tlb_targets: Arc::new(AtomicUsize::new(0)),
            mapping_slots: BTreeMap::new(),
            has_huge_mapping_slots: false,
            swapped_pages: BTreeMap::new(),
            swap_scan_cursor: None,
            #[cfg(all(test, axtest))]
            fail_eviction_after_unmap: false,
            #[cfg(all(test, axtest))]
            fail_restore_after_detach: false,
            retired_mapping_batches: RawSpinLock::new(Vec::new()),
        })
    }

    /// Returns the stable identity used by scheduler activation and TLB
    /// obligations. It is independent of the page-table root address.
    pub const fn address_space_id(&self) -> AddressSpaceId {
        self.id
    }

    /// Returns the current VMA/PTE publication epoch.
    pub fn vm_epoch(&self) -> VmEpoch {
        self.mutation_gate.current_epoch()
    }

    pub(crate) fn tlb_targets(&self) -> Arc<AtomicUsize> {
        self.tlb_targets.clone()
    }

    pub(crate) fn published_epoch_source(&self) -> Arc<core::sync::atomic::AtomicU64> {
        self.published_epoch.clone()
    }

    fn publish_mutation_classified(
        &mut self,
        mut mutation: PreparedMutation,
    ) -> Result<MutationPublication, CommitMutationError> {
        let mut next_resident = self.resident_pages;
        next_resident
            .checked_apply(mutation.receipt().resident_delta)
            .map_err(CommitMutationError::Unpublished)?;
        match self.mutation_gate.commit_in_place(&mut mutation) {
            Ok(new_epoch) => {
                self.resident_pages = next_resident;
                self.published_epoch.store(
                    new_epoch.get(),
                    core::sync::atomic::Ordering::Release,
                );
                self.resident_watermark
                    .observe_resident_total(self.resident_pages.total());
                Ok(MutationPublication::Complete)
            }
            Err(MutationError::TlbPending) => {
                self.resident_pages = next_resident;
                self.published_epoch.store(
                    self.mutation_gate.current_epoch().get(),
                    core::sync::atomic::Ordering::Release,
                );
                // The epoch and mapping graph are already published even
                // though old translations and owners remain quarantined.
                // Linux likewise records RSS high-water before reclaiming the
                // old page-table view; a TLB timeout must not hide the new RSS.
                self.resident_watermark
                    .observe_resident_total(self.resident_pages.total());
                Ok(MutationPublication::PendingTlb)
            }
            Err(error) => Err(CommitMutationError::Unpublished(
                Self::map_unpublished_mutation_error(error),
            )),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_single_fault_mutation(
        &mut self,
        base_epoch: VmEpoch,
        range: TlbRange,
        fresh_install: bool,
        pte_delta: PteDelta,
        mapping_delta: MappingDelta,
        resident_delta: ResidentDelta,
        local_flush: impl FnOnce(),
    ) -> Result<(MutationPublication, bool), CommitMutationError> {
        let mut next_resident = self.resident_pages;
        next_resident
            .checked_apply(resident_delta)
            .map_err(CommitMutationError::Unpublished)?;
        match self.mutation_gate.commit_single_fault(
            self.id,
            base_epoch,
            range,
            fresh_install,
            &self.tlb_targets,
            pte_delta,
            mapping_delta,
            resident_delta,
            local_flush,
        ) {
            Ok((new_epoch, local_flushed)) => {
                self.resident_pages = next_resident;
                self.published_epoch.store(
                    new_epoch.get(),
                    core::sync::atomic::Ordering::Release,
                );
                self.resident_watermark
                    .observe_resident_total(self.resident_pages.total());
                Ok((MutationPublication::Complete, local_flushed))
            }
            Err(MutationError::TlbPending) => {
                self.resident_pages = next_resident;
                self.published_epoch.store(
                    self.mutation_gate.current_epoch().get(),
                    core::sync::atomic::Ordering::Release,
                );
                self.resident_watermark
                    .observe_resident_total(self.resident_pages.total());
                Ok((MutationPublication::PendingTlb, false))
            }
            Err(error) => Err(CommitMutationError::Unpublished(
                Self::map_unpublished_mutation_error(error),
            )),
        }
    }

    fn map_unpublished_mutation_error(error: MutationError) -> StarryError {
        match error {
            MutationError::ResourceExhausted => StarryError::NoMemory,
            MutationError::PendingTlbOverlap => StarryError::ResourceBusy,
            MutationError::NeedsRepair
            | MutationError::EpochExhausted
            | MutationError::EpochConflict
            | MutationError::WrongState
            | MutationError::ApplyFailed
            | MutationError::TlbPending => StarryError::BadState,
        }
    }

    fn commit_mutation_classified(
        &mut self,
        mutation: PreparedMutation,
    ) -> Result<(), CommitMutationError> {
        match self.publish_mutation_classified(mutation)? {
            MutationPublication::Complete => Ok(()),
            MutationPublication::PendingTlb => {
                // Compatibility callers still use the synchronous service.
                // Faults use `publish_mutation_classified` directly, drop the
                // address-space mutex, and complete this platform operation
                // outside every VMA/PTE/rmap lock.
                self.service_pending_tlb()
                    .map(|_| ())
                    .map_err(CommitMutationError::PublishedPendingTlb)
            }
        }
    }

    fn commit_mutation(&mut self, mutation: PreparedMutation) -> StarryResult {
        match self.commit_mutation_classified(mutation) {
            Ok(()) => Ok(()),
            Err(CommitMutationError::PublishedPendingTlb(error)) => Err(error),
            Err(CommitMutationError::Unpublished(error)) => {
                // Most compatibility callers have already applied a
                // backend/PTE delta and do not retain an inverse.  They must
                // remain quarantined.  Transactional callers such as fault
                // use `commit_mutation_classified` directly and restore their
                // preimage before returning.
                self.mutation_gate.mark_needs_repair();
                Err(error)
            }
        }
    }

    /// Completes outstanding address-space-tagged TLB obligations.
    ///
    /// The request snapshot and active-CPU source can outlive the address-space
    /// mutex. Platform shootdown therefore runs without a VMA, PTE, rmap, or
    /// page-cache lock, after which the short acknowledgement phase retires the
    /// matching receipts and quarantined owners.
    pub fn service_pending_tlb(&self) -> StarryResult<usize> {
        let requests = self
            .mutation_gate
            .pending_requests()
            .map_err(|_| StarryError::NoMemory)?;
        Self::flush_tlb_requests(&requests, &self.tlb_targets)?;
        self.acknowledge_tlb_requests(&requests)
    }

    fn flush_tlb_requests(requests: &[TlbRequest], tlb_targets: &AtomicUsize) -> StarryResult {
        for request in requests {
            let pending_targets = request.pending();
            // `tlb_targets` is the full-flush fallback's equivalent of
            // Linux's loaded-mm footprint. A bit can only be cleared after
            // another root is installed and the local TLB is flushed.
            let live_targets =
                pending_targets & tlb_targets.load(core::sync::atomic::Ordering::Acquire);
            if request.ranges.is_empty() && live_targets != 0 {
                ax_runtime::hal::cache::flush_tlb_all_on_cpus(live_targets)
                    .map_err(Self::map_tlb_shootdown_error)?;
            } else if live_targets != 0 {
                for range in &request.ranges {
                    ax_runtime::hal::cache::flush_tlb_range_on_cpus(
                        live_targets,
                        range.start,
                        range.size,
                    )
                    .map_err(Self::map_tlb_shootdown_error)?;
                }
            }
        }
        Ok(())
    }

    fn map_tlb_shootdown_error(error: ax_runtime::hal::cache::TlbShootdownError) -> StarryError {
        match error {
            ax_runtime::hal::cache::TlbShootdownError::Timeout => StarryError::TimedOut,
            ax_runtime::hal::cache::TlbShootdownError::Unsupported
            | ax_runtime::hal::cache::TlbShootdownError::CpuOffline => StarryError::Unsupported,
            ax_runtime::hal::cache::TlbShootdownError::GenerationExhausted => {
                StarryError::Errno(syscalls::Errno::EOVERFLOW)
            }
            ax_runtime::hal::cache::TlbShootdownError::Platform => StarryError::Io,
        }
    }

    fn acknowledge_tlb_requests(&self, requests: &[TlbRequest]) -> StarryResult<usize> {
        let mut completed = 0;
        for request in requests {
            let pending_targets = request.pending();
            // Every target now has either a shootdown proof or a root-switch
            // proof. A later activation installs the published epoch and
            // performs its required local tag/full flush before use.
            for cpu in 0..usize::BITS as usize {
                if pending_targets & (1usize << cpu) == 0 {
                    continue;
                }
                match self.mutation_gate.acknowledge(self.id, request.epoch, cpu) {
                    Ok(_) | Err(MutationError::WrongState) | Err(MutationError::TlbPending) => {}
                    Err(_) => return Err(StarryError::BadState),
                }
                self.tlb_quarantine
                    .acknowledge(self.id, request.epoch, cpu)
                    .map_err(|_| StarryError::NoMemory)?;
            }
            if self
                .mutation_gate
                .pending_request(self.id, request.epoch)
                .is_none()
            {
                self.release_retired_mapping_owners(request.epoch);
            }
            completed += 1;
        }
        Ok(completed)
    }

    fn prepare_mutation(&self) -> PreparedMutation {
        self.mutation_gate
            .begin_with_active_targets(self.id, self.tlb_targets.clone())
    }

    /// Begins a metadata-only publication that cannot leave stale hardware
    /// translations.  Unlike a PTE mutation, it deliberately captures no
    /// active CPU targets and therefore cannot manufacture a full-flush
    /// obligation for a VMA advice-bit change.
    fn prepare_metadata_mutation(&self) -> PreparedMutation {
        self.mutation_gate.begin(self.id, 0)
    }

    fn prepare_mutation_range(&self, start: VirtAddr, size: usize) -> PreparedMutation {
        let mut mutation = self.prepare_mutation();
        if let Some(range) = TlbRange::new(start, size) {
            mutation.add_tlb_range(range);
        }
        mutation
    }

    /// Begins a fresh-PTE publication that cannot invalidate an older present
    /// translation. Linux installs a previously-none fault PTE under the PTL
    /// and returns through `update_mmu_cache()` without a remote shootdown;
    /// only permission changes and page replacement require an active-CPU TLB
    /// obligation. The range remains in the receipt for auditability.
    fn prepare_fresh_pte_mutation_range(&self, start: VirtAddr, size: usize) -> PreparedMutation {
        prepare_mapping_publication_mutation(
            &self.mutation_gate,
            self.id,
            &self.tlb_targets,
            start,
            size,
            false,
        )
    }

    /// Reserves and captures every owner that may become unreachable when a
    /// materialized mapping in `range` is detached.  This runs before the PTE
    /// mutation, so allocation or cache-identity failure leaves the published
    /// state untouched.
    /// Records one VMA's backend, and the file-cache pins its shared lease
    /// keeps alive, into the retired-mapping owners.
    fn collect_retired_mapping_owner(
        &self,
        entry: &Arc<VmaEntry>,
        range: VirtAddrRange,
        owners: &mut RetiredMappingOwners,
    ) -> StarryResult {
        owners
            .backends
            .try_reserve(1)
            .map_err(|_| StarryError::NoMemory)?;
        let backend = entry.operation_clone();

        if backend.shared_file_lease().is_some() {
            let start = entry.start().max(range.start).align_down_4k();
            let end = entry.end().min(range.end);
            let file_range = VirtAddrRange::new(start, end);
            let count = self.mapping_slots_overlapping(file_range).count();
            owners
                .cache_pins
                .try_reserve(count)
                .map_err(|_| StarryError::NoMemory)?;
            for (_, slot) in self.mapping_slots_overlapping(file_range) {
                if slot.state() != SlotState::Present
                    || slot.mapping != backend.mapping_id()
                    || slot.page_order != PageOrder::BASE
                {
                    return Err(StarryError::BadState);
                }
                let paddr = slot.mapped_paddr().ok_or(StarryError::BadState)?;
                let (installed, _, page_size) = self.pt.query(slot.va)?;
                if installed != paddr || page_size != PAGE_SIZE_4K {
                    return Err(StarryError::BadState);
                }
                let pin = backend
                    .pin_file_cache_owner_for_mapping(slot.va, paddr)?
                    .ok_or(StarryError::BadState)?;
                owners.cache_pins.push(pin);
            }
        }
        owners.backends.push(backend);
        Ok(())
    }

    fn prepare_retired_mapping_owners(
        &self,
        range: VirtAddrRange,
    ) -> StarryResult<RetiredMappingOwners> {
        try_reserve_irq_vec(&self.retired_mapping_batches, 1).map_err(|_| StarryError::NoMemory)?;

        let mut owners = RetiredMappingOwners::default();
        // Only the VMAs the range covers matter here. Breaking out of a
        // full-map iteration saved nothing: `iter_entries` builds the entire
        // vector before the loop reads its first entry.
        let mut failure = None;
        self.vma_root.for_each_overlapping_entry(range, |entry| {
            match self.collect_retired_mapping_owner(entry, range, &mut owners) {
                Ok(()) => true,
                Err(err) => {
                    failure = Some(err);
                    false
                }
            }
        });
        if let Some(err) = failure {
            return Err(err);
        }

        let matching_slots = self.mapping_slots_overlapping(range).count();
        owners
            .pages
            .try_reserve(matching_slots)
            .map_err(|_| StarryError::NoMemory)?;
        for (_, slot) in self.mapping_slots_overlapping(range) {
            if slot.state() != SlotState::Present {
                return Err(StarryError::BadState);
            }
            owners.pages.push(slot.page.clone());
        }
        Ok(owners)
    }

    /// Reserves ownership for every intermediate page-table frame that an
    /// unmap may detach. The occupied-leaf count is a strict upper bound: one
    /// leaf removal returns at most one move-only reclaim token.
    fn prepare_page_table_reclaims(
        &self,
        ranges: &[VirtAddrRange],
    ) -> StarryResult<MappingMutationContext> {
        try_reserve_irq_vec(&self.retired_mapping_batches, 1).map_err(|_| StarryError::NoMemory)?;
        let capacity = self.occupied_pte_leaves_overlapping(ranges)?.len();
        MappingMutationContext::for_published_mutation(capacity)
    }

    /// Reserves frame ownership for file eviction and anonymous swap.
    /// Both allocations happen before the PTE is detached, so an allocation
    /// failure is an ordinary retry with no visible state change.
    fn prepare_deferred_eviction_owners(
        &self,
        pages: &[(MappingSlotKey, Arc<PageObject>)],
    ) -> StarryResult<RetiredMappingOwners> {
        try_reserve_irq_vec(&self.retired_mapping_batches, 1).map_err(|_| StarryError::NoMemory)?;
        let mut owners = RetiredMappingOwners::default();
        owners
            .deferred_evictions
            .try_reserve(pages.len())
            .map_err(|_| StarryError::NoMemory)?;
        owners
            .page_tables
            .try_reserve(pages.len())
            .map_err(|_| StarryError::NoMemory)?;
        owners
            .deferred_evictions
            .extend(pages.iter().map(|(_, page)| page.clone()));
        Ok(owners)
    }

    fn park_retired_mapping_owners(&self, epoch: VmEpoch, owners: RetiredMappingOwners) {
        if owners.is_empty() {
            return;
        }
        // Capacity was reserved by `prepare_retired_mapping_owners` before
        // any PTE changed, so this publication cannot allocate or fail.
        self.retired_mapping_batches
            .lock_irqsave()
            .push(RetiredMappingBatch { epoch, owners });
    }

    fn park_page_table_reclaims(&self, epoch: VmEpoch, context: MappingMutationContext) {
        if context.is_empty() {
            return;
        }
        let owners = RetiredMappingOwners {
            page_tables: context.into_page_tables(),
            ..RetiredMappingOwners::default()
        };
        self.park_retired_mapping_owners(epoch, owners);
    }

    fn release_retired_mapping_owners(&self, epoch: VmEpoch) {
        loop {
            let batch = {
                let mut batches = self.retired_mapping_batches.lock_irqsave();
                batches
                    .iter()
                    .position(|batch| batch.epoch == epoch)
                    .map(|index| batches.swap_remove(index))
            };
            let Some(mut batch) = batch else {
                break;
            };
            debug_assert!(!batch.owners.is_empty());
            for page in &batch.owners.deferred_evictions {
                page.complete_eviction_tlb();
            }
            for tables in batch.owners.page_tables.drain(..) {
                // SAFETY: this batch is removed only after the matching
                // address-space receipt has no pending CPU acknowledgement.
                unsafe { tables.reclaim() };
            }
            // Cache pins may take the page-cache lock in Drop.  Release them
            // only after the IRQ-safe batch lock is gone.
            drop(batch);
        }
    }

    fn pending_retired_mapping_batches(&self) -> usize {
        self.retired_mapping_batches.lock_irqsave().len()
    }

    #[cfg(test)]
    fn pending_retired_page_table_reclaims(&self) -> usize {
        self.retired_mapping_batches
            .lock_irqsave()
            .iter()
            .map(|batch| batch.owners.page_tables.len())
            .sum()
    }

    fn confirm_restored_mapping_owners(
        &self,
        epoch: VmEpoch,
        ranges: &[VirtAddrRange],
    ) -> StarryResult {
        for range in ranges {
            crate::mm::flush_tlb_range_sync(range.start, range.size())?;
        }
        self.release_retired_mapping_owners(epoch);
        Ok(())
    }

    /// Number of mutations whose remote TLB obligations are not complete.
    pub fn pending_tlb_obligations(&self) -> usize {
        self.mutation_gate.pending_count()
    }

    /// Snapshot of outstanding shootdown requests.  The caller may submit
    /// these to the platform IPI layer without retaining an address-space
    /// metadata lock.
    pub fn pending_tlb_requests(&self) -> StarryResult<Vec<TlbRequest>> {
        self.mutation_gate
            .pending_requests()
            .map_err(|_| StarryError::NoMemory)
    }

    /// Records one remote acknowledgement and returns frames that became safe
    /// to reclaim from the quarantine.
    pub fn acknowledge_tlb(
        &self,
        space_id: AddressSpaceId,
        epoch: VmEpoch,
        cpu: usize,
    ) -> StarryResult<Vec<FrameLease>> {
        match self.mutation_gate.acknowledge(space_id, epoch, cpu) {
            Ok(_) | Err(MutationError::TlbPending) => {}
            Err(MutationError::WrongState)
                if self.tlb_quarantine.contains_request(space_id, epoch) =>
            {
                // The last gate acknowledgement may have removed the receipt
                // just before this caller drained the frame quarantine.  The
                // frame-level obligation is still authoritative, so accept
                // this idempotent late acknowledgement.
            }
            Err(_) => return Err(StarryError::ResourceBusy),
        }
        let released = self
            .tlb_quarantine
            .acknowledge(space_id, epoch, cpu)
            .map_err(|_| StarryError::NoMemory)?;
        if self
            .mutation_gate
            .pending_request(space_id, epoch)
            .is_none()
        {
            self.release_retired_mapping_owners(epoch);
        }
        Ok(released)
    }

    pub fn quarantine_frame(
        &self,
        frame: FrameLease,
        request: TlbRequest,
    ) -> Result<(), QuarantineFailure> {
        self.tlb_quarantine.try_defer(frame, request)
    }

    fn validate_region(&self, start: VirtAddr, size: usize) -> StarryResult {
        if self.mutation_gate.needs_repair() {
            return Err(StarryError::BadState);
        }
        if size == 0 || !self.contains_range(start, size) {
            return Err(StarryError::NoMemory);
        }
        if !start.is_aligned_4k() || !is_aligned_4k(size) {
            return Err(StarryError::InvalidInput);
        }
        Ok(())
    }

    /// Retains the exact materialized leaves and their frame owners before a
    /// mapping replacement starts.  The immutable VMA root is deliberately
    /// not changed here; it remains the publication preimage until commit.
    fn capture_mapping_preimage(&self, range: VirtAddrRange) -> StarryResult<MappingPreimage> {
        self.capture_mapping_preimage_ranges(&[range])
    }

    /// Retains one coherent metadata and resident-leaf preimage for several
    /// disjoint ranges.  `mremap` uses this before publishing its destination
    /// so a later PTE or metadata failure can restore both the source and a
    /// replaced fixed target, rather than merely deleting the new target.
    fn capture_mapping_preimage_ranges(
        &self,
        ranges: &[VirtAddrRange],
    ) -> StarryResult<MappingPreimage> {
        for (index, range) in ranges.iter().enumerate() {
            self.validate_region(range.start, range.size())?;
            if ranges[..index]
                .iter()
                .any(|previous| previous.overlaps(*range))
            {
                return Err(StarryError::InvalidInput);
            }
        }
        let resident_slots = self.materialized_slots_overlapping(ranges)?;
        let mut leaves = Vec::new();
        leaves
            .try_reserve(resident_slots.len())
            .map_err(|_| StarryError::NoMemory)?;
        for (key, slot, occupied_leaf) in resident_slots {
            let page_size = occupied_leaf.range.size();
            let end = slot
                .va
                .checked_add(page_size)
                .ok_or(StarryError::BadState)?;
            let range = ranges
                .iter()
                .find(|range| slot.overlaps(**range))
                .ok_or(StarryError::BadState)?;
            // A partial huge-leaf replacement needs the THP split receipt.
            // Reject it before mutation until that typed split path is active;
            // restoring only part of a block descriptor would be unsound.
            if slot.va < range.start || end > range.end {
                return Err(StarryError::OperationNotSupported);
            }
            let paddr = occupied_leaf.paddr;
            let backend = self
                .vma_root
                .lookup_entry(slot.va)
                .map(|entry| entry.operation_clone())
                .ok_or(StarryError::BadState)?;
            let page = slot.page.clone();
            let frame_start = page.frame().paddr().as_usize();
            let frame_end = frame_start
                .checked_add(page.frame().size())
                .ok_or(StarryError::BadState)?;
            let leaf_start = paddr.as_usize();
            let leaf_end = leaf_start
                .checked_add(page_size)
                .ok_or(StarryError::BadState)?;
            if key.va != slot.va
                || slot.state() != SlotState::Present
                || slot.mm_id != self.id
                || slot.mapping != backend.mapping_id()
                || slot.mapped_paddr() != Some(paddr)
                || leaf_start < frame_start
                || leaf_end > frame_end
            {
                return Err(StarryError::BadState);
            }
            leaves.push(ResidentLeafPreimage {
                va: slot.va,
                paddr,
                page_size,
                flags: occupied_leaf.flags,
                backend,
                page,
                slot,
            });
        }
        let mut swapped = Vec::new();
        for range in ranges {
            for (&address, page) in self.swapped_pages.range(range.start..range.end) {
                swapped.try_reserve(1).map_err(|_| StarryError::NoMemory)?;
                swapped.push((address, page.clone()));
            }
        }
        Ok(MappingPreimage {
            vma_root: self.vma_root.clone(),
            vm_stat: self.vm_stat.snapshot(),
            leaves,
            swapped,
        })
    }

    /// Reverts a not-yet-published mapping using the retained materialized
    /// preimage.  Returning an error means the caller must enter NeedsRepair;
    /// it must never report the original syscall error as if state were old.
    fn restore_mapping_preimage(
        &mut self,
        range: VirtAddrRange,
        preimage: MappingPreimage,
    ) -> StarryResult {
        self.restore_mapping_preimage_ranges(&[range], preimage)
    }

    /// Aborts an unpublished mapping mutation by restoring its exact software
    /// and materialized-page-table preimage.  `MemorySet` deliberately reports
    /// `NeedsRepair` after a partial PTE apply because it cannot prove its own
    /// metadata-only rollback repaired the page table.  At this layer we own
    /// the retained frame/backend references and can make that proof; only a
    /// complete restore is allowed to clear the repair latch and return the
    /// original syscall error.
    fn abort_unpublished_mapping_mutation(
        &mut self,
        range: VirtAddrRange,
        preimage: MappingPreimage,
        original_error: StarryError,
    ) -> StarryResult {
        self.abort_unpublished_parked_mapping_mutation(range, preimage, None, original_error)
    }

    /// Restores a file-eviction delta that failed before epoch publication.
    /// The caller may cancel its EvictionLease only when this returns `Err`:
    /// `NeedsRepair` means restoration could not be proved and deliberately
    /// leaves the page pinned in Evicting.
    fn abort_mapping_eviction_mutation(
        &mut self,
        ranges: &[VirtAddrRange],
        preimage: MappingPreimage,
        parked_epoch: Option<VmEpoch>,
        original_error: StarryError,
    ) -> Result<EvictMappingOutcome, StarryError> {
        match self.restore_mapping_preimage_ranges(ranges, preimage) {
            Ok(()) => {
                if let Some(epoch) = parked_epoch
                    && self.confirm_restored_mapping_owners(epoch, ranges).is_err()
                {
                    self.mutation_gate.mark_needs_repair();
                    return Ok(EvictMappingOutcome::NeedsRepair);
                }
                self.mutation_gate.clear_repair();
                Err(original_error)
            }
            Err(_) => {
                self.mutation_gate.mark_needs_repair();
                Ok(EvictMappingOutcome::NeedsRepair)
            }
        }
    }

    /// Variant of [`Self::abort_unpublished_mapping_mutation`] for an unmap
    /// or replacement whose detached owners were already parked for the next
    /// epoch.  The batch is released only after the old PTE/rmap graph has
    /// been proved restored; an indeterminate restore deliberately keeps the
    /// extra owners alive for a repair worker.
    fn abort_unpublished_parked_mapping_mutation(
        &mut self,
        range: VirtAddrRange,
        preimage: MappingPreimage,
        parked_epoch: Option<VmEpoch>,
        original_error: StarryError,
    ) -> StarryResult {
        self.abort_unpublished_parked_mapping_mutation_ranges(
            &[range],
            preimage,
            parked_epoch,
            original_error,
        )
    }

    fn abort_unpublished_parked_mapping_mutation_ranges(
        &mut self,
        ranges: &[VirtAddrRange],
        preimage: MappingPreimage,
        parked_epoch: Option<VmEpoch>,
        original_error: StarryError,
    ) -> StarryResult {
        match self.restore_mapping_preimage_ranges(ranges, preimage) {
            Ok(()) => {
                if let Some(epoch) = parked_epoch
                    && self.confirm_restored_mapping_owners(epoch, ranges).is_err()
                {
                    self.mutation_gate.mark_needs_repair();
                    return Err(StarryError::BadState);
                }
                self.mutation_gate.clear_repair();
                Err(original_error)
            }
            Err(_) => {
                self.mutation_gate.mark_needs_repair();
                Err(StarryError::BadState)
            }
        }
    }

    /// Aborts an unpublished mapping mutation that first materialized one or
    /// two THP boundary splits.  The exact leaf/slot preimage is restored
    /// before collapsing the deposited child table back into the original
    /// huge descriptor; only then may parked owners be released.
    fn abort_unpublished_split_mapping_mutation(
        &mut self,
        range: VirtAddrRange,
        preimage: MappingPreimage,
        parked_epoch: Option<VmEpoch>,
        splits: Vec<AppliedHugeSplit>,
        original_error: StarryError,
    ) -> StarryResult {
        self.abort_unpublished_split_mapping_mutation_ranges(
            &[range],
            preimage,
            parked_epoch,
            splits,
            original_error,
        )
    }

    /// Multi-range form used by mremap.  Resident source/target preimages are
    /// restored before deposited child tables are collapsed, matching the
    /// inverse of prepare/apply ordering.
    fn abort_unpublished_split_mapping_mutation_ranges(
        &mut self,
        ranges: &[VirtAddrRange],
        preimage: MappingPreimage,
        parked_epoch: Option<VmEpoch>,
        splits: Vec<AppliedHugeSplit>,
        original_error: StarryError,
    ) -> StarryResult {
        if self
            .restore_mapping_preimage_ranges(ranges, preimage)
            .is_ok()
            && self.rollback_applied_huge_splits(splits)
        {
            if let Some(epoch) = parked_epoch
                && self.confirm_restored_mapping_owners(epoch, ranges).is_err()
            {
                self.mutation_gate.mark_needs_repair();
                return Err(StarryError::BadState);
            }
            self.mutation_gate.clear_repair();
            Err(original_error)
        } else {
            self.mutation_gate.mark_needs_repair();
            Err(StarryError::BadState)
        }
    }

    /// Reverts a prepared boundary split when no mapping leaf has otherwise
    /// changed.  This is used for allocation/capture failures between split
    /// apply and the first backend unmap.
    fn abort_unpublished_huge_splits(
        &mut self,
        splits: Vec<AppliedHugeSplit>,
        original_error: StarryError,
    ) -> StarryResult {
        if self.rollback_applied_huge_splits(splits) {
            self.mutation_gate.clear_repair();
            Err(original_error)
        } else {
            self.mutation_gate.mark_needs_repair();
            Err(StarryError::BadState)
        }
    }

    fn restore_mapping_preimage_ranges(
        &mut self,
        ranges: &[VirtAddrRange],
        preimage: MappingPreimage,
    ) -> StarryResult {
        let mut current_memfds = Vec::new();
        for range in ranges {
            current_memfds.extend(crate::syscall::memfd_collect_metas_touching_mprotect_range(
                self,
                range.start,
                range.size(),
            ));
        }
        let MappingPreimage {
            vma_root,
            vm_stat,
            leaves,
            swapped,
        } = preimage;
        if self.detach_current_materialized_ranges(ranges).is_err() {
            self.mutation_gate.mark_needs_repair();
            return Err(StarryError::BadState);
        }
        for range in ranges {
            self.detach_mapping_slots(*range)?;
        }
        #[cfg(all(test, axtest))]
        if core::mem::take(&mut self.fail_restore_after_detach) {
            return Err(StarryError::NoMemory);
        }
        for range in ranges {
            self.forget_swap_range(*range);
        }
        self.swapped_pages.extend(swapped);
        self.vma_root = vma_root.clone();
        for leaf in leaves {
            if leaf
                .backend
                .restore_resident_preimage(
                    ResidentLeafRestore {
                        va: leaf.va,
                        paddr: leaf.paddr,
                        page_size: leaf.page_size,
                        flags: leaf.flags,
                        page: Some(&leaf.page),
                    },
                    &mut self.pt,
                )
                .is_err()
            {
                self.mutation_gate.mark_needs_repair();
                return Err(StarryError::BadState);
            }
            let key = MappingSlotKey {
                space_id: self.id,
                va: leaf.va,
            };
            if self.mapping_slots.contains_key(&key)
                || !leaf.slot.restore()
                || self.mapping_slots.insert(key, leaf.slot).is_some()
            {
                self.mutation_gate.mark_needs_repair();
                return Err(StarryError::BadState);
            }
            leaf.page.set_resident_kind(
                self.mapping_slots
                    .get(&key)
                    .and_then(|slot| slot.resident_kind()),
            );
        }
        self.vma_root = vma_root;
        self.vm_stat.restore(vm_stat);
        crate::syscall::memfd_resync_shared_writable_counts_after_mprotect(self, &current_memfds);
        for range in ranges {
            let restored_memfds = crate::syscall::memfd_collect_metas_touching_mprotect_range(
                self,
                range.start,
                range.size(),
            );
            crate::syscall::memfd_resync_shared_writable_counts_after_mprotect(
                self,
                &restored_memfds,
            );
        }
        Ok(())
    }

    /// Finds a free area that can accommodate the given size.
    ///
    /// The search starts from the given hint address, and the area should be
    /// within the given limit range.
    ///
    /// Returns the start address of the free area. Returns None if no such area
    /// is found.
    pub fn find_free_area(
        &self,
        hint: VirtAddr,
        size: usize,
        limit: VirtAddrRange,
        align: usize,
    ) -> Option<VirtAddr> {
        self.vma_root.find_free_area(hint, size, limit, align)
    }

    /// Returns immutable VMA metadata that can cross a lock or I/O boundary.
    pub fn find_area_snapshot(&self, vaddr: VirtAddr) -> Option<Arc<VmaSnapshot>> {
        self.vma_root.lookup(vaddr)
    }

    /// Returns the physical 4 KiB page base and effective flags for a
    /// materialized mapping at vaddr.
    ///
    /// This narrow query is used by the LinuxKPI current-mm adapter. It does
    /// not fault the address in and does not expose the page-table owner.
    pub fn query_mapping(&self, vaddr: VirtAddr) -> Option<(usize, MappingFlags)> {
        let (physical, flags, _) = self.pt.query(vaddr).ok()?;
        Some((physical.as_usize() & !0xfff, flags))
    }

    /// Publishes an immutable VMA index snapshot for procfs and fault readers.
    pub fn vma_map_snapshot(&self) -> Arc<VmaMap> {
        self.vma_root.clone()
    }

    /// Returns owned VMA snapshots intersecting a checked range.
    pub fn vma_snapshots_in_range(
        &self,
        start: VirtAddr,
        size: usize,
    ) -> StarryResult<Vec<Arc<VmaSnapshot>>> {
        let range =
            VirtAddrRange::try_from_start_size(start, size).ok_or(StarryError::InvalidInput)?;
        if range.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self.vma_root.lookup_range(range))
    }

    /// Visit borrowed mapping metadata while the caller holds the MM guard.
    /// Keep full path/inode inspection on the maps and smaps paths only.
    pub(super) fn visit_vma_accounting(
        &self,
        mut visit: impl FnMut(&VmaSnapshot, Option<&str>, bool),
    ) -> StarryResult<()> {
        for entry in self.vma_root.iter_entries() {
            let (anon_name, shared) = entry.operation().accounting_info()?;
            visit(entry.snapshot(), anon_name, shared);
        }
        Ok(())
    }

    pub(crate) fn vma_inspection_records(&self) -> StarryResult<Vec<VmaInspectionRecord>> {
        let mut records = Vec::new();
        records
            .try_reserve(self.vma_root.len())
            .map_err(|_| StarryError::NoMemory)?;
        for entry in self.vma_root.iter_entries() {
            records.push(entry.inspection_record()?);
        }
        Ok(records)
    }

    pub(crate) fn max_mapped_end(&self) -> Option<VirtAddr> {
        self.vma_root.iter().last().map(|vma| vma.range.end)
    }

    pub(crate) fn next_advice_fragment(
        &self,
        cursor: VirtAddr,
        end: VirtAddr,
    ) -> Option<VmaAdviceFragment> {
        if cursor >= end {
            return None;
        }
        let mut fragment = None;
        self.vma_root
            .for_each_overlapping_entry(VirtAddrRange::new(cursor, end), |entry| {
                fragment = entry.advice_fragment(cursor, end);
                false
            });
        fragment
    }

    pub(crate) fn validate_mprotect_mapping_capabilities(
        &self,
        start: VirtAddr,
        size: usize,
        flags: MappingFlags,
    ) -> StarryResult<Vec<SharedFileMappingLease>> {
        let range =
            VirtAddrRange::try_from_start_size(start, size).ok_or(StarryError::InvalidInput)?;
        if !range.is_empty()
            && let Some(entry) = self.vma_root.lookup_entry_ref(start)
            && range.end <= entry.end()
        {
            let operation = entry.operation();
            operation.check_mprotect_flags(flags)?;
            let mut files = Vec::new();
            if let Some(file) = operation.shared_file_lease() {
                files.try_reserve(1).map_err(|_| StarryError::NoMemory)?;
                files.push(file);
            }
            return Ok(files);
        }
        let operations = self.mapping_operation_fragments(range, true)?;
        let mut files = Vec::new();
        files
            .try_reserve(operations.len())
            .map_err(|_| StarryError::NoMemory)?;
        for (_, operation) in operations {
            operation.check_mprotect_flags(flags)?;
            if let Some(file) = operation.shared_file_lease() {
                files.push(file);
            }
        }
        Ok(files)
    }

    pub(crate) fn shared_futex_identity(&self, address: VirtAddr) -> Option<SharedFutexIdentity> {
        self.vma_root
            .lookup_entry(address)
            .and_then(|entry| entry.operation().shared_futex_identity(address))
    }

    pub(crate) fn mincore_probe(&self, address: VirtAddr) -> Option<VmaResidencyProbe> {
        self.vma_root
            .lookup_entry(address)
            .map(|entry| entry.residency_probe())
    }

    pub(crate) fn mremap_source(&self, address: VirtAddr) -> Option<VmaMremapSource> {
        self.vma_root
            .lookup_entry(address)
            .map(|entry| entry.mremap_source())
    }

    pub(crate) fn shared_file_vma_at(&self, address: VirtAddr) -> Option<SharedFileVmaRecord> {
        self.vma_root
            .lookup_entry(address)
            .and_then(|entry| entry.shared_file_record())
    }

    /// Collects only shared-file records intersecting a mutation range.
    pub(crate) fn shared_file_vmas_in(&self, range: VirtAddrRange) -> Vec<SharedFileVmaRecord> {
        let mut records = Vec::new();
        self.vma_root.for_each_overlapping_entry(range, |entry| {
            if let Some(record) = entry.shared_file_record() {
                records.push(record);
            }
            true
        });
        records
    }

    pub(crate) fn shared_file_vmas(&self) -> Vec<SharedFileVmaRecord> {
        self.vma_root
            .iter_entries()
            .filter_map(|entry| entry.shared_file_record())
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mremap_move_from_source(
        &mut self,
        source: &VmaMremapSource,
        src: VirtAddr,
        src_size: usize,
        target: VirtAddr,
        target_size: usize,
        huge_page_advice: HugePageAdvice,
        dontunmap: bool,
        source_offset: usize,
        replace_target: bool,
        memlock_limit: Option<MemlockLimit>,
    ) -> StarryResult {
        let operation = source.relocated_operation(target, source_offset, target_size)?;
        self.mremap_move_transaction(
            src,
            src_size,
            target,
            target_size,
            MappingPermissions {
                current: source.rights(),
                reported: source.reported_rights(),
                maximum: source.max_rights(),
            },
            operation,
            huge_page_advice,
            source.lock_mode(),
            source.advice_policy(),
            dontunmap,
            replace_target,
            memlock_limit,
        )
    }

    /// Emulate nonlinear file windows by replacing a range of one shared
    /// mapping. Check all fragments before publishing any change.
    pub(crate) fn remap_file_pages(
        &mut self,
        start: VirtAddr,
        size: usize,
        page: u32,
        limit: MemlockLimit,
    ) -> StarryResult {
        let end = start
            .as_usize()
            .checked_add(size)
            .ok_or(StarryError::InvalidInput)?;
        let source = self.mremap_source(start).ok_or(StarryError::InvalidInput)?;
        let backend = source.file_window(start, page)?;
        let mut cursor = source.end();
        while cursor.as_usize() < end {
            let next = self
                .mremap_source(cursor)
                .ok_or(StarryError::InvalidInput)?;
            if !source.same_window_policy(&next) {
                return Err(StarryError::InvalidInput);
            }
            cursor = next.end();
        }
        self.map_mremap_duplicate(
            start,
            size,
            MappingPermissions {
                current: source.rights(),
                reported: source.reported_rights(),
                maximum: source.max_rights(),
            },
            backend,
            MappingPublication::mremap(
                true,
                source.huge_page_advice(),
                source.lock_mode(),
                source.advice_policy(),
                source.lock_mode().is_locked().then_some(limit),
            ),
        )
    }

    pub(crate) fn duplicate_shared_mremap_source(
        &mut self,
        source: &VmaMremapSource,
        target: VirtAddr,
        target_size: usize,
        source_offset: usize,
        replace_target: bool,
        memlock_limit: Option<MemlockLimit>,
    ) -> StarryResult {
        let object = source.shared_object().ok_or(StarryError::InvalidInput)?;
        let backend_start = target
            .as_usize()
            .checked_sub(source_offset)
            .map(VirtAddr::from_usize)
            .ok_or(StarryError::InvalidInput)?;
        self.map_mremap_duplicate(
            target,
            target_size,
            MappingPermissions {
                current: source.rights(),
                reported: source.reported_rights(),
                maximum: source.rights(),
            },
            MappingOperation::new_shared(backend_start, object),
            MappingPublication::mremap(
                replace_target,
                source.huge_page_advice(),
                source.lock_mode(),
                source.advice_policy(),
                memlock_limit,
            ),
        )
    }

    fn pinned_pages(&self) -> u64 {
        self.io_pins
            .as_ref()
            .map_or(0, |v| v.load(core::sync::atomic::Ordering::Acquire) as u64)
    }

    /// Charge the whole vector before faulting anything in. Its owner can
    /// outlive exec or exit, so release never depends on a live mm.
    pub(crate) fn charge_io_pins(
        &mut self,
        count: usize,
        limit: MemlockLimit,
    ) -> StarryResult<IoPinCharge> {
        let locked = self.vma_root.locked_pages().ok_or(StarryError::BadState)?;
        limit.validate(
            locked
                .saturating_add(self.pinned_pages())
                .saturating_add(count as u64),
        )?;
        let counter = self
            .io_pins
            .get_or_insert_with(|| Arc::new(AtomicUsize::new(0)))
            .clone();
        counter.fetch_add(count, core::sync::atomic::Ordering::AcqRel);
        Ok(IoPinCharge { counter, count })
    }

    /// Retain the frame via its VM owner, including the correct subpage
    /// offset for a split huge folio. Never pin device pages.
    pub(crate) fn io_frame(&self, va: VirtAddr) -> Option<FrameLease> {
        let key = MappingSlotKey {
            space_id: self.id,
            va,
        };
        let (_, slot) = self.mapping_slots.range(..=key).next_back()?;
        let (pa, flags) = self.query_mapping(va)?;
        if !flags.contains(MappingFlags::USER | MappingFlags::WRITE)
            || slot.state() != SlotState::Present
            || slot.resident_kind().is_none()
        {
            return None;
        }
        let offset = va.as_usize().checked_sub(slot.va.as_usize())?;
        if offset >= PAGE_SIZE_4K.checked_shl(slot.page_order.get().into())? {
            return None;
        }
        let lease = slot
            .page
            .frame()
            .sublease(slot.frame_offset().checked_add(offset)?, PAGE_SIZE_4K)?;
        (lease.paddr().as_usize() == pa).then_some(lease)
    }

    fn validate_memlock_successor(
        &self,
        successor: &VmaMap,
        memlock_limit: Option<MemlockLimit>,
    ) -> StarryResult {
        let previous_locked = self.vma_root.locked_pages().ok_or(StarryError::BadState)?;
        let successor_locked = successor.locked_pages().ok_or(StarryError::BadState)?;
        if successor_locked <= previous_locked {
            return Ok(());
        }
        memlock_limit
            .ok_or(StarryError::BadState)?
            .validate(successor_locked.saturating_add(self.pinned_pages()))
    }

    fn publish_vma_metadata_successor(
        &mut self,
        previous_root: Arc<VmaMap>,
        successor: VmaMap,
        operation: &'static str,
    ) -> StarryResult {
        let before_vmas = previous_root.len();
        let after_vmas = successor.len();
        let mut mutation = self.prepare_metadata_mutation();
        mutation.set_vma_delta(VmaDelta {
            split: u32::try_from(after_vmas.saturating_sub(before_vmas)).unwrap_or(u32::MAX),
            merged: u32::try_from(before_vmas.saturating_sub(after_vmas)).unwrap_or(u32::MAX),
            ..VmaDelta::default()
        });
        self.vma_root = Arc::new(successor);
        match self.commit_mutation_classified(mutation) {
            Ok(()) => Ok(()),
            Err(CommitMutationError::Unpublished(error)) => {
                self.vma_root = previous_root;
                Err(error)
            }
            Err(CommitMutationError::PublishedPendingTlb(error)) => {
                // Metadata-only receipts have an empty target mask. Reaching
                // this branch is an invariant failure, not a recoverable TLB
                // timeout that a syscall may report as partially committed.
                self.mutation_gate.mark_needs_repair();
                warn!(
                    "metadata-only {operation} unexpectedly required TLB acknowledgement: {error}"
                );
                Err(StarryError::BadState)
            }
        }
    }

    /// Publishes Linux-compatible transparent-huge-page advice for a mapped
    /// VMA range without changing any materialized PTE.
    ///
    /// The immutable root is the sole owner of this per-VMA policy.  A failed
    /// metadata commit restores the previous root; because no translation is
    /// changed, the receipt carries no TLB target or retirement obligation.
    pub fn advise_huge_pages(
        &mut self,
        start: VirtAddr,
        size: usize,
        advice: HugePageAdvice,
    ) -> StarryResult {
        self.validate_region(start, size)?;
        let range =
            VirtAddrRange::try_from_start_size(start, size).ok_or(StarryError::InvalidInput)?;
        let previous_root = self.vma_root.clone();
        let affected = previous_root.lookup_range(range);
        if affected.is_empty() || !previous_root.contains_range(start, size) {
            return Err(StarryError::NoMemory);
        }
        if affected.iter().all(|vma| vma.huge_page_advice == advice) {
            return Ok(());
        }

        let successor = previous_root
            .with_huge_page_advice(range, advice)
            .ok_or(StarryError::NoMemory)?;
        self.publish_vma_metadata_successor(previous_root, successor, "VMA THP advice")
    }

    /// Publishes one Linux access, fork-inheritance or dump policy update.
    /// The immutable VMA root is both the current state and rollback preimage.
    pub(crate) fn advise_vma_policy(
        &mut self,
        start: VirtAddr,
        size: usize,
        update: VmaAdviceUpdate,
    ) -> StarryResult {
        self.validate_region(start, size)?;
        let range =
            VirtAddrRange::try_from_start_size(start, size).ok_or(StarryError::InvalidInput)?;
        let previous_root = self.vma_root.clone();
        let affected = previous_root.lookup_range(range);
        if affected.is_empty() || !previous_root.contains_range(start, size) {
            return Err(StarryError::NoMemory);
        }
        // Linux hugetlb VMAs have a file backing even for MAP_ANONYMOUS;
        // Starry models that choice as an explicit page-size policy instead.
        if matches!(update, VmaAdviceUpdate::WipeOnFork(true))
            && affected
                .iter()
                .any(|vma| matches!(vma.group.page_policy, PageSizePolicy::ExplicitHuge { .. }))
        {
            return Err(StarryError::InvalidInput);
        }
        if affected
            .iter()
            .all(|vma| vma.advice_policy.apply(update) == vma.advice_policy)
        {
            return Ok(());
        }
        let successor = previous_root
            .with_advice_update(range, update)
            .ok_or(StarryError::NoMemory)?;
        if matches!(update, VmaAdviceUpdate::WipeOnFork(true)) {
            self.publish_wipe_on_fork(previous_root, successor, range)
        } else {
            self.publish_vma_metadata_successor(previous_root, successor, "VMA madvise policy")
        }
    }

    /// Publishes Linux `VM_LOCKED`/`VM_LOCKONFAULT` policy for a fully mapped
    /// range. The policy is part of the immutable VMA root, so split, merge,
    /// `mprotect`, `mremap`, `msync`, and proc readers observe one coherent
    /// fact. Page population is deliberately a separate operation: Linux
    /// publishes the lock policy before `__mm_populate`, and a later populate
    /// failure does not undo the VMA flags.
    /// Construct the entire successor before publication. A limit failure
    /// cannot leave the first VMAs locked or change the future policy.
    pub(crate) fn lock_all(
        &mut self,
        current: Option<VmaLockMode>,
        future: VmaLockMode,
        limit: Option<MemlockLimit>,
    ) -> StarryResult {
        if let Some(mode) = current {
            let previous = self.vma_root.clone();
            let mut next = (*previous).clone();
            for entry in previous.iter_entries() {
                if entry.snapshot().lock_mode == mode || entry.operation().is_linear() {
                    continue;
                }
                next = next
                    .with_lock_mode(entry.range(), mode)
                    .ok_or(StarryError::NoMemory)?;
            }
            if let Some(limit) = limit {
                limit.validate(
                    next.locked_pages()
                        .ok_or(StarryError::BadState)?
                        .saturating_add(self.pinned_pages()),
                )?;
            }
            self.publish_vma_metadata_successor(previous, next, "lockall")?;
        }
        self.future_lock = future;
        Ok(())
    }

    pub(crate) fn resident_in(&self, range: VirtAddrRange) -> usize {
        self.mapping_slots_overlapping(range)
            .map(|(_, slot)| {
                let end = slot.va + (PAGE_SIZE_4K << slot.page_order.get());
                end.min(range.end) - slot.va.max(range.start)
            })
            .sum()
    }

    fn set_vma_lock_mode(
        &mut self,
        start: VirtAddr,
        size: usize,
        lock_mode: VmaLockMode,
        memlock_limit: Option<MemlockLimit>,
    ) -> StarryResult {
        self.validate_region(start, size)?;
        let range =
            VirtAddrRange::try_from_start_size(start, size).ok_or(StarryError::InvalidInput)?;
        let previous_root = self.vma_root.clone();
        let affected = previous_root.lookup_range(range);
        if affected.is_empty() || !previous_root.contains_range(start, size) {
            return Err(StarryError::NoMemory);
        }
        if affected.iter().all(|vma| vma.lock_mode == lock_mode) {
            return Ok(());
        }

        let successor = previous_root
            .with_lock_mode(range, lock_mode)
            .ok_or(StarryError::NoMemory)?;
        self.validate_memlock_successor(&successor, memlock_limit)?;
        self.publish_vma_metadata_successor(previous_root, successor, "VMA lock update")
    }

    pub(crate) fn lock_vma_range(
        &mut self,
        start: VirtAddr,
        size: usize,
        lock_mode: VmaLockMode,
        memlock_limit: MemlockLimit,
    ) -> StarryResult {
        if !lock_mode.is_locked() {
            return Err(StarryError::InvalidInput);
        }
        self.set_vma_lock_mode(start, size, lock_mode, Some(memlock_limit))
    }

    pub(crate) fn unlock_vma_range(&mut self, start: VirtAddr, size: usize) -> StarryResult {
        self.set_vma_lock_mode(start, size, VmaLockMode::Unlocked, None)
    }

    /// Publishes the exact PageObject owners returned by one backend PTE
    /// operation.
    ///
    /// Linux fault paths carry a referenced folio into the PTL critical
    /// section, recheck the PTE, establish the new rmap and only then publish
    /// or replace the PTE. Starry's backend currently applies the PTE before
    /// returning to this outer mutation gate, so this method performs the
    /// corresponding identity recheck and publishes the MappingSlot/rmap
    /// before the mutation receipt can become visible. The PTE's raw physical
    /// address is validation data only; it is never used to discover or create
    /// a PageObject.
    fn publish_prepared_pte_owners(
        &mut self,
        operation: &MappingOperation,
        range: VirtAddrRange,
        materialization: &PteMaterialization,
    ) -> StarryResult<PteOwnerPublication> {
        let owners = materialization.owners();
        if owners.len() <= 1 {
            return self.publish_single_pte_owner(
                operation,
                range,
                owners.first(),
                materialization.satisfied_pages(),
            );
        }
        // An ordered page-table walk yields unique keys if VAs strictly
        // increase. Only unordered batches need a separate sorted index.
        if !owners.windows(2).all(|pair| pair[0].va < pair[1].va) {
            let mut addresses = Vec::new();
            addresses
                .try_reserve(owners.len())
                .map_err(|_| StarryError::NoMemory)?;
            addresses.extend(owners.iter().map(|owner| owner.va));
            addresses.sort_unstable();
            if addresses.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err(StarryError::BadState);
            }
        }

        let mut publications = Vec::new();
        publications
            .try_reserve(owners.len())
            .map_err(|_| StarryError::NoMemory)?;
        let mut mapping_delta = MappingDelta::default();
        let mut resident_delta = ResidentDelta::default();

        // Bulk populate may carry multiple leaves. Prepare every fallible slot
        // and rmap owner before publishing the first one so rollback retains a
        // complete inverse operation.
        for owner in owners {
            let publication = self.prepare_slot_publication(operation, range, owner)?;
            mapping_delta.attached = mapping_delta
                .attached
                .checked_add(publication.mapping_delta.attached)
                .ok_or(StarryError::BadState)?;
            mapping_delta.detached = mapping_delta
                .detached
                .checked_add(publication.mapping_delta.detached)
                .ok_or(StarryError::BadState)?;
            resident_delta.checked_add_assign(publication.resident_delta)?;
            publications.push(publication);
        }

        for publication in publications {
            self.apply_slot_publication(operation, publication)?;
        }
        Ok(PteOwnerPublication {
            satisfied_pages: materialization.satisfied_pages(),
            mapping_delta,
            resident_delta,
        })
    }

    fn publish_prepared_fault_owner(
        &mut self,
        operation: &MappingOperation,
        range: VirtAddrRange,
        materialization: &FaultMaterialization,
        pte_already_verified: bool,
        slot_verified_vacant: bool,
    ) -> StarryResult<PteOwnerPublication> {
        let Some(owner) = materialization.owner() else {
            return Ok(PteOwnerPublication {
                satisfied_pages: materialization.satisfied_pages(),
                ..PteOwnerPublication::default()
            });
        };
        let publication = self.prepare_slot_publication_inner(
            operation,
            range,
            owner,
            pte_already_verified,
            slot_verified_vacant,
        )?;
        let mapping_delta = publication.mapping_delta;
        let resident_delta = publication.resident_delta;
        self.apply_slot_publication_inner(operation, publication, slot_verified_vacant)?;
        Ok(PteOwnerPublication {
            satisfied_pages: materialization.satisfied_pages(),
            mapping_delta,
            resident_delta,
        })
    }

    fn publish_single_pte_owner(
        &mut self,
        operation: &MappingOperation,
        range: VirtAddrRange,
        owner: Option<&PreparedPteOwner>,
        satisfied_pages: usize,
    ) -> StarryResult<PteOwnerPublication> {
        let Some(owner) = owner else {
            return Ok(PteOwnerPublication {
                satisfied_pages,
                ..PteOwnerPublication::default()
            });
        };
        let publication =
            self.prepare_slot_publication_inner(operation, range, owner, false, false)?;
        let mapping_delta = publication.mapping_delta;
        let resident_delta = publication.resident_delta;
        self.apply_slot_publication(operation, publication)?;
        Ok(PteOwnerPublication {
            satisfied_pages,
            mapping_delta,
            resident_delta,
        })
    }

    #[inline(always)]
    fn prepare_slot_publication(
        &mut self,
        operation: &MappingOperation,
        range: VirtAddrRange,
        owner: &PreparedPteOwner,
    ) -> StarryResult<PreparedSlotPublication> {
        self.prepare_slot_publication_inner(operation, range, owner, false, false)
    }

    #[inline(always)]
    fn prepare_slot_publication_inner(
        &mut self,
        operation: &MappingOperation,
        range: VirtAddrRange,
        owner: &PreparedPteOwner,
        pte_already_verified: bool,
        slot_verified_vacant: bool,
    ) -> StarryResult<PreparedSlotPublication> {
        let va = owner.va;
        let paddr = owner.paddr;
        let page_size = owner.page_size;
        let page = &owner.page;
        let resident_kind = owner.resident_kind;
        let transition = owner.transition;
        let provider_publication = owner.provider_publication;
        if page_size < PAGE_SIZE_4K || !page_size.is_power_of_two() || !va.is_aligned(page_size) {
            return Err(StarryError::BadState);
        }
        let leaf_range =
            VirtAddrRange::try_from_start_size(va, page_size).ok_or(StarryError::BadState)?;
        if !range.contains_range(leaf_range) {
            return Err(StarryError::BadState);
        }
        let frame_start = page.frame().paddr().as_usize();
        let frame_end = frame_start
            .checked_add(page.frame().size())
            .ok_or(StarryError::BadState)?;
        let leaf_start = paddr.as_usize();
        let leaf_end = leaf_start
            .checked_add(page_size)
            .ok_or(StarryError::BadState)?;
        if leaf_start < frame_start || leaf_end > frame_end {
            return Err(StarryError::BadState);
        }
        if !pte_already_verified {
            // Publication validates ownership even when PROT_NONE disables
            // translation. This does not grant access to the mapped bytes.
            match self.pt.query_occupied(va) {
                Ok((pte, level))
                    if self.pt.mapping_size_for_level(level) == Some(page_size)
                        && pte.paddr(level > 1) == paddr => {}
                Ok(_) | Err(_) => return Err(StarryError::BadState),
            }
        }
        if !matches!(page.state(), PageState::Present | PageState::LazyFree) {
            return Err(StarryError::BadState);
        }

        let key = MappingSlotKey {
            space_id: self.id,
            va,
        };
        let previous = if slot_verified_vacant {
            None
        } else {
            self.mapping_slots.get(&key).cloned()
        };
        let order = page_size
            .trailing_zeros()
            .checked_sub(PAGE_SIZE_4K.trailing_zeros())
            .and_then(|order| u8::try_from(order).ok())
            .map(PageOrder::new)
            .ok_or(StarryError::BadState)?;
        let same_owner = previous.as_ref().is_some_and(|slot| {
            slot.state() == SlotState::Present
                && slot.mapping == operation.mapping_id()
                && slot.page_order == order
                && slot.mapped_paddr() == Some(paddr)
                && Arc::ptr_eq(&slot.page, page)
                && (order == PageOrder::BASE || slot.has_huge_split_deposit())
        });
        match transition {
            PteOwnerTransition::Updated if !same_owner => return Err(StarryError::BadState),
            PteOwnerTransition::Replaced if previous.is_none() || same_owner => {
                return Err(StarryError::BadState);
            }
            PteOwnerTransition::Installed
            | PteOwnerTransition::Replaced
            | PteOwnerTransition::Updated => {}
        }

        let replacement = if same_owner {
            None
        } else {
            let split_deposit = if order == PageOrder::BASE {
                None
            } else {
                Some(self.pt.prepare_huge_split(va)?)
            };
            let frame_offset = paddr
                .as_usize()
                .checked_sub(page.frame().paddr().as_usize())
                .ok_or(StarryError::BadState)?;
            let slot = MappingSlot::new_with_frame_offset(
                operation.mapping_id(),
                self.id,
                va,
                order,
                page.clone(),
                frame_offset,
                resident_kind,
            )
            .ok_or(StarryError::BadState)?;
            let slot = match split_deposit {
                Some(deposit) => slot.attach_huge_split_deposit(deposit)?,
                None => slot,
            };
            Some(Arc::new(slot))
        };
        let mut mapping_delta = MappingDelta::default();
        let mut resident_delta = ResidentDelta::default();
        if !same_owner {
            mapping_delta.attached = 1;
            mapping_delta.detached = u32::from(previous.is_some());
        }
        if let Some(previous) = &previous {
            let pages = 1i64
                .checked_shl(previous.page_order.get().into())
                .ok_or(StarryError::BadState)?;
            resident_delta
                .checked_add_assign(ResidentDelta::for_pages(previous.resident_kind(), -pages))?;
        }
        let pages = 1i64
            .checked_shl(order.get().into())
            .ok_or(StarryError::BadState)?;
        resident_delta.checked_add_assign(ResidentDelta::for_pages(resident_kind, pages))?;
        Ok(PreparedSlotPublication {
            key,
            previous,
            replacement,
            resident_kind,
            provider_publication,
            mapping_delta,
            resident_delta,
        })
    }

    #[inline(always)]
    fn apply_slot_publication(
        &mut self,
        operation: &MappingOperation,
        publication: PreparedSlotPublication,
    ) -> StarryResult {
        self.apply_slot_publication_inner(operation, publication, false)
    }

    #[inline(always)]
    fn apply_slot_publication_inner(
        &mut self,
        operation: &MappingOperation,
        publication: PreparedSlotPublication,
        slot_verified_vacant: bool,
    ) -> StarryResult {
        let PreparedSlotPublication {
            key,
            previous,
            replacement,
            resident_kind,
            provider_publication,
            mapping_delta: _,
            resident_delta: _,
        } = publication;
        let Some(replacement) = replacement else {
            let current = self.mapping_slots.get(&key).ok_or(StarryError::BadState)?;
            if previous
                .as_ref()
                .is_none_or(|previous| !Arc::ptr_eq(previous, current))
            {
                return Err(StarryError::BadState);
            }
            current.set_resident_kind(resident_kind);
            current.page.set_resident_kind(resident_kind);
            if provider_publication == ProviderPublication::Pending {
                operation.finish_page_publication(key.va, &current.page)?;
            }
            return Ok(());
        };

        if let Some(previous) = &previous {
            let Some(current) = self.mapping_slots.remove(&key) else {
                return Err(StarryError::BadState);
            };
            if !Arc::ptr_eq(previous, &current) || !current.detach() {
                self.mapping_slots.insert(key, current);
                return Err(StarryError::BadState);
            }
        } else if !slot_verified_vacant && self.mapping_slots.contains_key(&key) {
            return Err(StarryError::BadState);
        }

        if !replacement.publish() {
            if let Some(previous) = previous
                && (!previous.restore() || self.mapping_slots.insert(key, previous).is_some())
            {
                self.mutation_gate.mark_needs_repair();
            }
            return Err(StarryError::BadState);
        }
        if provider_publication == ProviderPublication::Pending
            && let Err(error) = operation.finish_page_publication(key.va, &replacement.page)
        {
            let replacement_detached = replacement.detach();
            let previous_restored = previous.is_none_or(|previous| {
                previous.restore() && self.mapping_slots.insert(key, previous).is_none()
            });
            if !replacement_detached || !previous_restored {
                self.mutation_gate.mark_needs_repair();
                return Err(StarryError::BadState);
            }
            return Err(error);
        }
        if replacement.page_order > PageOrder::BASE {
            self.has_huge_mapping_slots = true;
        }
        if self.mapping_slots.insert(key, replacement).is_some() {
            self.mutation_gate.mark_needs_repair();
            return Err(StarryError::BadState);
        }
        Ok(())
    }

    fn detach_mapping_slots(&mut self, range: VirtAddrRange) -> StarryResult {
        // Rollback can run after the allocator refused a large request.
        // Never allocate another extent-sized list just to remove the slots.
        const BATCH: usize = 32;
        loop {
            let keys: heapless::Vec<_, BATCH> = self
                .mapping_slots_overlapping(range)
                .take(BATCH)
                .map(|(key, _)| *key)
                .collect();
            if keys.is_empty() {
                return Ok(());
            }
            for key in keys {
                let slot = self
                    .mapping_slots
                    .remove(&key)
                    .ok_or(StarryError::BadState)?;
                if !slot.detach() {
                    self.mapping_slots.insert(key, slot);
                    return Err(StarryError::BadState);
                }
            }
        }
    }

    /// Validate identities and coalesce adjacent base-page retirement ranges.
    fn mapping_slot_ranges(
        &self,
        pages: &[(MappingSlotKey, Arc<PageObject>)],
    ) -> StarryResult<Vec<VirtAddrRange>> {
        let mut ranges: Vec<VirtAddrRange> = Vec::new();
        ranges
            .try_reserve(pages.len())
            .map_err(|_| StarryError::NoMemory)?;
        for (key, page) in pages {
            let slot = self.mapping_slots.get(key).ok_or(StarryError::BadState)?;
            if key.space_id != self.id
                || slot.page_order != PageOrder::BASE
                || !Arc::ptr_eq(&slot.page, page)
            {
                return Err(StarryError::BadState);
            }
            let range = VirtAddrRange::from_start_size(key.va, PAGE_SIZE_4K);
            if let Some(last) = ranges.last_mut() {
                if last.end > range.start {
                    return Err(StarryError::InvalidInput);
                }
                if last.end == range.start {
                    *last = VirtAddrRange::new(last.start, range.end);
                    continue;
                }
            }
            ranges.push(range);
        }
        Ok(ranges)
    }

    /// Single-page file eviction shares the same transaction as batched swap.
    pub(crate) fn evict_mapping_slot(
        &mut self,
        key: MappingSlotKey,
        page: &Arc<PageObject>,
    ) -> Result<EvictMappingOutcome, StarryError> {
        self.evict_mapping_slots(&[(key, page.clone())])
    }

    /// Retain all frames until one receipt acknowledges the whole batch.
    fn evict_mapping_slots(
        &mut self,
        pages: &[(MappingSlotKey, Arc<PageObject>)],
    ) -> Result<EvictMappingOutcome, StarryError> {
        if pages.is_empty() {
            return Ok(EvictMappingOutcome::Complete);
        }
        let ranges = self.mapping_slot_ranges(pages)?;
        let preimage = self.capture_mapping_preimage_ranges(&ranges)?;
        let mut retired_owner = self.prepare_deferred_eviction_owners(pages)?;
        let mut mutation = self.prepare_mutation();
        for range in &ranges {
            mutation.add_tlb_range(
                TlbRange::new(range.start, range.size()).ok_or(StarryError::BadState)?,
            );
        }
        let retire_epoch = mutation
            .receipt()
            .base_epoch
            .checked_next()
            .ok_or(StarryError::BadState)?;
        let mut resident_delta = ResidentDelta::default();
        // Validate every leaf before changing the first one.
        for (key, _) in pages {
            let slot = self.mapping_slots.get(key).ok_or(StarryError::BadState)?;
            let plan = self.pt.plan_unmap_page(key.va)?;
            if slot.mapped_paddr() != Some(plan.paddr()) || plan.page_size() != PAGE_SIZE_4K {
                return Err(StarryError::BadState);
            }
            resident_delta
                .checked_add_assign(ResidentDelta::for_pages(slot.resident_kind(), -1))?;
        }
        mutation.set_pte_delta(PteDelta {
            unmapped: u32::try_from(pages.len()).map_err(|_| StarryError::InvalidInput)?,
            ..PteDelta::default()
        });
        mutation.set_mapping_delta(MappingDelta {
            detached: u32::try_from(pages.len()).map_err(|_| StarryError::InvalidInput)?,
            ..MappingDelta::default()
        });
        mutation.set_resident_delta(resident_delta);
        let apply_result = (|| -> StarryResult {
            for (key, page) in pages {
                let expected_paddr = self
                    .mapping_slots
                    .get(key)
                    .ok_or(StarryError::BadState)?
                    .mapped_paddr();
                let unmapped = {
                    let _structure = self.pte_domain.lock_structure();
                    let _stripe = self
                        .pte_domain
                        .lock_range(VirtAddrRange::from_start_size(key.va, PAGE_SIZE_4K));
                    self.pt.unmap_page_deferred(key.va)?
                };
                if !unmapped.3.is_empty() {
                    retired_owner.page_tables.push(unmapped.3);
                }
                if Some(unmapped.0) != expected_paddr || unmapped.2 != PAGE_SIZE_4K {
                    return Err(StarryError::BadState);
                }
                let removed = self
                    .mapping_slots
                    .remove(key)
                    .ok_or(StarryError::BadState)?;
                if !Arc::ptr_eq(&removed.page, page) || !removed.detach() {
                    return Err(StarryError::BadState);
                }
                #[cfg(all(test, axtest))]
                if core::mem::take(&mut self.fail_eviction_after_unmap) {
                    return Err(StarryError::NoMemory);
                }
            }
            Ok(())
        })();
        // A partial apply followed by a failed restore must retain the old
        // frames and page tables just like a published, unacknowledged unmap.
        self.park_retired_mapping_owners(retire_epoch, retired_owner);
        if let Err(error) = apply_result {
            return self.abort_mapping_eviction_mutation(
                &ranges,
                preimage,
                Some(retire_epoch),
                error,
            );
        }
        match self.commit_mutation_classified(mutation) {
            Ok(()) => {
                self.release_retired_mapping_owners(retire_epoch);
                Ok(EvictMappingOutcome::Complete)
            }
            Err(CommitMutationError::PublishedPendingTlb(_)) => {
                Ok(EvictMappingOutcome::PublishedPendingTlb)
            }
            Err(CommitMutationError::Unpublished(error)) => {
                self.abort_mapping_eviction_mutation(&ranges, preimage, Some(retire_epoch), error)
            }
        }
    }

    /// Write-protect a file-cache page before its writeback snapshot.
    pub(crate) fn protect_mapping_slot(
        &mut self,
        key: MappingSlotKey,
        page: &Arc<PageObject>,
    ) -> StarryResult {
        self.protect_mapping_slots(&[(key, page.clone())])
    }

    /// One write-protection receipt freezes every selected page before any
    /// compression begins. Preparation and rollback retain the original owners.
    fn protect_mapping_slots(
        &mut self,
        pages: &[(MappingSlotKey, Arc<PageObject>)],
    ) -> StarryResult {
        if self.mutation_gate.needs_repair() {
            return Err(StarryError::BadState);
        }
        // Read-only PTEs do not prove that an earlier writable translation
        // has been revoked. The MM owner must complete its pending receipts
        // before a retry may expose these frames to writeback or compression.
        if self.mutation_gate.pending_count() != 0 {
            return Err(StarryError::ResourceBusy);
        }
        let ranges = self.mapping_slot_ranges(pages)?;
        let mut changes = Vec::new();
        changes
            .try_reserve(pages.len())
            .map_err(|_| StarryError::NoMemory)?;
        for (key, _) in pages {
            let slot = self.mapping_slots.get(key).ok_or(StarryError::BadState)?;
            let (pte, level) = self.pt.query_occupied(key.va)?;
            let paddr = pte.paddr(level > 1);
            let flags = pte.config(level > 1);
            if self.pt.mapping_size_for_level(level) != Some(PAGE_SIZE_4K)
                || !key.va.is_aligned(PAGE_SIZE_4K)
                || slot.mapped_paddr() != Some(paddr)
            {
                return Err(StarryError::BadState);
            }
            if flags.contains(MappingFlags::WRITE) {
                changes.push((key.va, paddr, flags - MappingFlags::WRITE));
            }
        }
        if changes.is_empty() {
            return Ok(());
        }
        let preimage = self.capture_mapping_preimage_ranges(&ranges)?;
        let retired_owner = self.prepare_deferred_eviction_owners(pages)?;
        let mut mutation = self.prepare_mutation();
        let retire_epoch = mutation
            .receipt()
            .base_epoch
            .checked_next()
            .ok_or(StarryError::BadState)?;
        for range in &ranges {
            mutation.add_tlb_range(
                TlbRange::new(range.start, range.size()).ok_or(StarryError::BadState)?,
            );
        }
        mutation.set_pte_delta(PteDelta {
            protected: u32::try_from(changes.len()).map_err(|_| StarryError::InvalidInput)?,
            ..PteDelta::default()
        });
        let apply_result = (|| -> StarryResult {
            for (address, paddr, flags) in changes {
                let _stripe = self
                    .pte_domain
                    .lock_range(VirtAddrRange::from_start_size(address, PAGE_SIZE_4K));
                self.pt.remap_page(address, paddr, flags)?;
            }
            Ok(())
        })();
        if let Err(error) = apply_result {
            self.park_retired_mapping_owners(retire_epoch, retired_owner);
            return self.abort_unpublished_parked_mapping_mutation_ranges(
                &ranges,
                preimage,
                Some(retire_epoch),
                error,
            );
        }
        match self.commit_mutation_classified(mutation) {
            Ok(()) => Ok(()),
            Err(CommitMutationError::PublishedPendingTlb(error)) => Err(error),
            Err(CommitMutationError::Unpublished(error)) => {
                // Restoration detaches resident slots before reinstalling
                // them. Its own failure cannot release old TLB-visible frames.
                self.park_retired_mapping_owners(retire_epoch, retired_owner);
                self.abort_unpublished_parked_mapping_mutation_ranges(
                    &ranges,
                    preimage,
                    Some(retire_epoch),
                    error,
                )
            }
        }
    }

    pub fn resident_mapping_slots(&self) -> Vec<Arc<MappingSlot>> {
        self.mapping_slots.values().cloned().collect()
    }

    fn capture_mapping_graph_snapshot(
        &self,
        ranges: &[VirtAddrRange],
    ) -> StarryResult<MappingGraphSnapshot> {
        #[cfg(all(test, axtest))]
        MAPPING_GRAPH_SNAPSHOT_CALLS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        let slot_count = ranges
            .iter()
            .map(|range| self.mapping_slots_overlapping(*range).count())
            .sum();
        let mut slots = Vec::new();
        slots
            .try_reserve(slot_count)
            .map_err(|_| StarryError::NoMemory)?;
        let mut seen = BTreeSet::new();
        let mut resident = ResidentPageCounts::default();
        for range in ranges {
            for (key, slot) in self.mapping_slots_overlapping(*range) {
                // One ordered range yields unique keys: its predecessor is
                // strictly before its inside range. Only multiple ranges can
                // encounter the same slot more than once.
                if slot.state() != SlotState::Present || (ranges.len() > 1 && !seen.insert(*key)) {
                    continue;
                }
                slots.push(MappingSlotFingerprint {
                    key: *key,
                    mapping: slot.mapping,
                    page: slot.page.id,
                    page_order: slot.page_order,
                });
                let pages = 1u64
                    .checked_shl(u32::from(slot.page_order.get()))
                    .ok_or(StarryError::BadState)?;
                match slot.resident_kind() {
                    Some(RssKind::Anon) => {
                        resident.anon = resident
                            .anon
                            .checked_add(pages)
                            .ok_or(StarryError::BadState)?;
                    }
                    Some(RssKind::File) => {
                        resident.file = resident
                            .file
                            .checked_add(pages)
                            .ok_or(StarryError::BadState)?;
                    }
                    Some(RssKind::Shmem) => {
                        resident.shmem = resident
                            .shmem
                            .checked_add(pages)
                            .ok_or(StarryError::BadState)?;
                    }
                    None => {}
                }
            }
        }
        slots.sort_unstable();
        Ok(MappingGraphSnapshot { slots, resident })
    }

    fn set_mapping_graph_receipt_delta(
        &self,
        mutation: &mut PreparedMutation,
        before: &MappingGraphSnapshot,
        ranges: &[VirtAddrRange],
    ) -> StarryResult {
        let after = self.capture_mapping_graph_snapshot(ranges)?;
        let (mapping_delta, resident_delta) = before.delta_to(&after)?;
        mutation.set_mapping_delta(mapping_delta);
        mutation.set_resident_delta(resident_delta);
        Ok(())
    }

    /// Returns the current resident set published by mutation receipts.
    pub(crate) fn resident_page_counts(&self) -> ResidentPageCounts {
        self.resident_pages
    }

    #[cfg(all(test, axtest))]
    fn reset_mapping_graph_snapshot_calls_for_test(&self) {
        MAPPING_GRAPH_SNAPSHOT_CALLS.store(0, core::sync::atomic::Ordering::Relaxed);
    }

    #[cfg(all(test, axtest))]
    fn mapping_graph_snapshot_calls_for_test(&self) -> usize {
        MAPPING_GRAPH_SNAPSHOT_CALLS.load(core::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn resident_hiwater_pages(&self) -> u64 {
        self.resident_watermark.hiwater_pages()
    }

    /// Collects executable operations for every VMA intersection in virtual
    /// order.  The returned values are owned, so no persistent-tree node is
    /// borrowed while a backend touches page tables or enters file I/O.
    fn mapping_operation_fragments(
        &self,
        range: VirtAddrRange,
        require_full_coverage: bool,
    ) -> StarryResult<Vec<(VirtAddrRange, MappingOperation)>> {
        let mut count = 0;
        self.vma_root.for_each_overlapping_entry(range, |_| {
            count += 1;
            true
        });
        let mut fragments = Vec::new();
        fragments
            .try_reserve(count)
            .map_err(|_| StarryError::NoMemory)?;
        let mut covered = range.start;
        self.vma_root.for_each_overlapping_entry(range, |entry| {
            let fragment =
                VirtAddrRange::new(entry.start().max(range.start), entry.end().min(range.end));
            if require_full_coverage && fragment.start > covered {
                return false;
            }
            covered = covered.max(fragment.end);
            fragments.push((fragment, entry.operation_clone()));
            true
        });
        if require_full_coverage && covered < range.end {
            return Err(StarryError::NoMemory);
        }
        Ok(fragments)
    }

    /// Detaches only leaves that are actually materialized for `operation`.
    /// This is used to clean a backend that reported failure after installing
    /// a prefix; unlike a whole-range unmap it is valid when the remaining
    /// addresses never acquired PTEs.
    fn detach_materialized_operation(
        &mut self,
        range: VirtAddrRange,
        operation: &MappingOperation,
    ) -> bool {
        let Ok(occupied) = self.occupied_pte_leaves_overlapping(&[range]) else {
            return false;
        };
        let leaves: Vec<_> = occupied.into_iter().map(|leaf| leaf.range).collect();
        if leaves
            .iter()
            .any(|leaf| !operation.validate_unmap_range(*leaf, &self.pt))
        {
            return false;
        }
        let Ok(mut context) = MappingMutationContext::for_rollback(leaves.len()) else {
            return false;
        };
        let detached = leaves.into_iter().all(|leaf| {
            operation
                .unmap_range(leaf, &mut context, &mut self.pt)
                .is_ok()
        });
        if !context.pte_changed() {
            return detached;
        }
        if crate::mm::flush_tlb_range_sync(range.start, range.size()).is_err() {
            return false;
        }
        // SAFETY: the synchronous all-CPU invalidation above covers every
        // detached leaf in this rollback range.
        unsafe { context.reclaim() };
        detached
    }

    /// Detaches every occupied leaf covered by the currently unpublished VMA
    /// root. The page-table walk visits allocated tables only, so rollback of
    /// a sparse multi-gigabyte mapping does not scan every virtual base page.
    fn detach_current_materialized_ranges(&mut self, ranges: &[VirtAddrRange]) -> StarryResult {
        let leaves = self.occupied_pte_leaves_overlapping(ranges)?;
        let mut context = MappingMutationContext::for_rollback(leaves.len())?;
        let mut operations = Vec::new();
        operations
            .try_reserve(leaves.len())
            .map_err(|_| StarryError::NoMemory)?;
        for leaf in leaves {
            let operation = self
                .vma_root
                .lookup_entry(leaf.range.start)
                .map(|entry| entry.operation_clone())
                .ok_or(StarryError::BadState)?;
            operations.push((leaf.range, operation));
        }
        if operations
            .iter()
            .any(|(leaf, operation)| !operation.validate_unmap_range(*leaf, &self.pt))
        {
            return Err(StarryError::BadState);
        }
        for (leaf, operation) in operations {
            if let Err(error) = operation.unmap_range(leaf, &mut context, &mut self.pt) {
                for range in ranges {
                    crate::mm::flush_tlb_range_sync(range.start, range.size())?;
                }
                // SAFETY: the synchronous invalidations cover every token
                // collected before the backend reported failure.
                unsafe { context.reclaim() };
                return Err(error);
            }
        }
        for range in ranges {
            crate::mm::flush_tlb_range_sync(range.start, range.size())?;
        }
        // SAFETY: all detached ranges completed synchronous system-wide
        // invalidation before any intermediate table frame is returned.
        unsafe { context.reclaim() };
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_mapping_successor(
        &self,
        range: VirtAddrRange,
        permissions: MappingPermissions,
        operation: &MappingOperation,
        huge_page_advice: HugePageAdvice,
        lock_mode: VmaLockMode,
        advice_policy: VmaAdvicePolicy,
        replace: bool,
    ) -> StarryResult<VmaMap> {
        let entry = self
            .vma_root
            .prepare_mapping_entry(
                range,
                permissions.current,
                permissions.reported,
                permissions.maximum,
                huge_page_advice,
                lock_mode,
                advice_policy,
                operation.clone(),
            )
            .ok_or(StarryError::BadState)?;
        let successor = self
            .vma_root
            .with_mapping_entry(entry, replace)
            .ok_or_else(|| {
                if !replace && self.vma_root.overlaps(range) {
                    StarryError::AlreadyExists
                } else {
                    StarryError::BadState
                }
            })?;
        Ok(successor)
    }

    /// Applies only the materialized PTE half of a prepared mapping. The
    /// caller owns the successor root and publishes it only after this phase
    /// has completed.
    fn apply_mapping_pages_unpublished(
        &mut self,
        range: VirtAddrRange,
        permissions: MappingPermissions,
        operation: &MappingOperation,
        replace: bool,
        context: &mut MappingMutationContext,
    ) -> StarryResult<PteMaterialization> {
        let replaced = if replace {
            self.mapping_operation_fragments(range, false)?
        } else {
            Vec::new()
        };
        if replaced
            .iter()
            .any(|(fragment, old)| !old.validate_unmap_range(*fragment, &self.pt))
            || (!replace && !operation.validate_map_range(range, &self.pt))
        {
            return Err(StarryError::BadState);
        }
        if replace {
            self.forget_swap_range(range);
        }
        for (fragment, old) in &replaced {
            old.unmap_range(*fragment, context, &mut self.pt)?;
        }
        match operation.map_range(range, permissions.current, &mut self.pt) {
            Ok(materialization) => Ok(materialization),
            Err(error) => {
                if !self.detach_materialized_operation(range, operation) {
                    self.mutation_gate.mark_needs_repair();
                    return Err(StarryError::BadState);
                }
                Err(error)
            }
        }
    }

    /// Applies a fresh mapping or a `MAP_FIXED` replacement while keeping the
    /// immutable successor unpublished until every backend step succeeds.
    #[allow(clippy::too_many_arguments)]
    fn apply_mapping_unpublished(
        &mut self,
        range: VirtAddrRange,
        permissions: MappingPermissions,
        operation: &MappingOperation,
        huge_page_advice: HugePageAdvice,
        lock_mode: VmaLockMode,
        advice_policy: VmaAdvicePolicy,
        memlock_limit: Option<MemlockLimit>,
        replace: bool,
        context: &mut MappingMutationContext,
    ) -> StarryResult<PteMaterialization> {
        let successor = self.prepare_mapping_successor(
            range,
            permissions,
            operation,
            huge_page_advice,
            lock_mode,
            advice_policy,
            replace,
        )?;
        self.validate_memlock_successor(&successor, memlock_limit)?;
        let materialization =
            self.apply_mapping_pages_unpublished(range, permissions, operation, replace, context)?;
        self.vma_root = Arc::new(successor);
        Ok(materialization)
    }

    fn apply_unmap_pages_unpublished(
        &mut self,
        range: VirtAddrRange,
        context: &mut MappingMutationContext,
    ) -> StarryResult {
        let operations = self.mapping_operation_fragments(range, false)?;
        if operations
            .iter()
            .any(|(fragment, operation)| !operation.validate_unmap_range(*fragment, &self.pt))
        {
            return Err(StarryError::BadState);
        }
        for (fragment, operation) in operations {
            operation.unmap_range(fragment, context, &mut self.pt)?;
        }
        self.forget_swap_range(range);
        Ok(())
    }

    /// Applies VMA/PTE removal from one precomputed persistent-tree successor.
    /// Holes are accepted, matching Linux `munmap`; every intersecting backend
    /// is validated before the first PTE is detached.
    fn apply_unmap_unpublished(
        &mut self,
        range: VirtAddrRange,
        context: &mut MappingMutationContext,
    ) -> StarryResult {
        let successor = self
            .vma_root
            .without_range(range)
            .ok_or(StarryError::BadState)?;
        self.apply_unmap_pages_unpublished(range, context)?;
        self.vma_root = Arc::new(successor);
        Ok(())
    }

    /// Applies only VMA metadata after the caller proved an ordinary private
    /// anonymous range has no occupied PTEs, slots, swap, or huge splits and
    /// validated the fresh-PTE gate. CowBackend::on_protect is a no-op;
    /// neither validation nor PTE protection has a materialized leaf to visit.
    fn apply_fresh_anonymous_protection_unpublished(
        &mut self,
        range: VirtAddrRange,
        flags: MappingFlags,
        reported_flags: MappingFlags,
    ) -> StarryResult {
        let successor = self
            .vma_root
            .with_permissions(range, flags, reported_flags)
            .ok_or(StarryError::NoMemory)?;
        self.vma_root = Arc::new(successor);
        Ok(())
    }

    /// Applies a complete mprotect carve from one immutable successor.
    fn apply_protection_unpublished(
        &mut self,
        range: VirtAddrRange,
        flags: MappingFlags,
        reported_flags: MappingFlags,
    ) -> StarryResult {
        let successor = self
            .vma_root
            .with_permissions(range, flags, reported_flags)
            .ok_or(StarryError::NoMemory)?;
        let operations = self.mapping_operation_fragments(range, true)?;
        if operations
            .iter()
            .any(|(fragment, operation)| !operation.validate_protect_range(*fragment, &self.pt))
        {
            return Err(StarryError::BadState);
        }
        for (fragment, operation) in operations {
            operation.protect_range(fragment, flags, &mut self.pt)?;
        }
        self.vma_root = Arc::new(successor);
        Ok(())
    }

    fn apply_extend_unpublished(
        &mut self,
        address: VirtAddr,
        additional_size: usize,
        memlock_limit: Option<MemlockLimit>,
    ) -> StarryResult<(VirtAddrRange, MappingOperation, PteMaterialization)> {
        let entry = self
            .vma_root
            .lookup_entry(address)
            .ok_or(StarryError::InvalidInput)?;
        let suffix = VirtAddrRange::try_from_start_size(entry.end(), additional_size)
            .ok_or(StarryError::InvalidInput)?;
        let operation = entry.operation_clone();
        let flags = entry.rights();
        let successor = self
            .vma_root
            .with_extended_right(address, additional_size)
            .ok_or(StarryError::AlreadyExists)?;
        self.validate_memlock_successor(&successor, memlock_limit)?;
        if !operation.validate_map_range(suffix, &self.pt) {
            return Err(StarryError::BadState);
        }
        let materialization = match operation.map_range(suffix, flags, &mut self.pt) {
            Ok(materialization) => materialization,
            Err(error) => {
                if !self.detach_materialized_operation(suffix, &operation) {
                    self.mutation_gate.mark_needs_repair();
                    return Err(StarryError::BadState);
                }
                return Err(error);
            }
        };
        self.vma_root = Arc::new(successor);
        Ok((suffix, operation, materialization))
    }

    /// Add a new linear mapping.
    ///
    /// See [`MappingOperation`] for more details about the mapping backends.
    ///
    /// The `flags` parameter indicates the mapping permissions and attributes.
    ///
    /// Returns an error if the address range is out of the address space or not
    /// aligned.
    pub fn map_linear(
        &mut self,
        start_vaddr: VirtAddr,
        start_paddr: PhysAddr,
        size: usize,
        flags: MappingFlags,
    ) -> StarryResult {
        self.validate_region(start_vaddr, size)?;
        let range = VirtAddrRange::from_start_size(start_vaddr, size);
        let preimage = self.capture_mapping_preimage(range)?;
        let graph_preimage = self.capture_mapping_graph_snapshot(&[range])?;
        let mut mutation = self.prepare_mutation_range(start_vaddr, size);

        if !start_paddr.is_aligned_4k() {
            return Err(StarryError::InvalidInput);
        }
        if start_paddr.checked_add(size).is_none() {
            return Err(StarryError::InvalidInput);
        }

        let operation = MappingOperation::new_linear(start_vaddr, start_paddr, false);
        let mut page_table_reclaims = MappingMutationContext::for_published_mutation(0)?;
        let materialization = match self.apply_mapping_unpublished(
            range,
            MappingPermissions {
                current: flags,
                reported: flags,
                maximum: flags,
            },
            &operation,
            HugePageAdvice::Default,
            VmaLockMode::Unlocked,
            VmaAdvicePolicy::default(),
            None,
            false,
            &mut page_table_reclaims,
        ) {
            Ok(materialization) => materialization,
            Err(error) => {
                return self.abort_unpublished_mapping_mutation(range, preimage, error);
            }
        };
        mutation.set_vma_delta(VmaDelta {
            inserted: 1,
            ..VmaDelta::default()
        });
        mutation.set_pte_delta(PteDelta {
            mapped: u32::try_from(size / PAGE_SIZE_4K).unwrap_or(u32::MAX),
            ..PteDelta::default()
        });
        self.vm_stat.on_map((size / PAGE_SIZE_4K) as u64);
        if let Err(error) = self.publish_prepared_pte_owners(&operation, range, &materialization) {
            return self.abort_unpublished_mapping_mutation(range, preimage, error);
        }
        if let Err(error) =
            self.set_mapping_graph_receipt_delta(&mut mutation, &graph_preimage, &[range])
        {
            return self.abort_unpublished_mapping_mutation(range, preimage, error);
        }
        match self.commit_mutation_classified(mutation) {
            Ok(()) => Ok(()),
            Err(CommitMutationError::PublishedPendingTlb(error)) => Err(error),
            Err(CommitMutationError::Unpublished(error)) => {
                self.abort_unpublished_mapping_mutation(range, preimage, error)
            }
        }
    }

    pub fn map(
        &mut self,
        start: VirtAddr,
        size: usize,
        flags: MappingFlags,
        populate: bool,
        backend: MappingOperation,
    ) -> StarryResult {
        self.map_with_reported_flags(start, size, flags, flags, populate, backend)
    }

    /// Applies a mapping and preserves the distinction between an unpublished
    /// failure and a published mutation whose TLB obligation is still
    /// pending.  Syscalls that also update an external ownership index (for
    /// example SysV SHM) must use this outcome-aware entry point so they can
    /// finish that bookkeeping even when the hardware shootdown cannot be
    /// acknowledged synchronously.
    pub(crate) fn map_outcome(
        &mut self,
        start: VirtAddr,
        size: usize,
        flags: MappingFlags,
        populate: bool,
        backend: MappingOperation,
    ) -> StarryResult<AddressSpaceMutationOutcome> {
        self.map_with_permissions_mode_classified(
            start,
            size,
            MappingPermissions {
                current: flags,
                reported: flags,
                maximum: flags,
            },
            populate,
            backend,
            MappingPublication::new(false),
        )
    }

    pub fn map_with_reported_flags(
        &mut self,
        start: VirtAddr,
        size: usize,
        flags: MappingFlags,
        reported_flags: MappingFlags,
        populate: bool,
        backend: MappingOperation,
    ) -> StarryResult {
        self.map_with_permissions(
            start,
            size,
            MappingPermissions {
                current: flags,
                reported: reported_flags,
                maximum: flags,
            },
            populate,
            backend,
        )
    }

    /// Maps a region and, when `replace` is true, atomically replaces any
    /// overlapping VMAs (the `MAP_FIXED` operation).  The replacement bit is
    /// deliberately explicit instead of making callers unmap first: an
    /// allocation, permission, or backend failure must leave the old mapping
    /// untouched.  [`MemorySet::map`] owns the preimage/rollback of the
    /// overlapping page-table fragments.
    pub fn map_with_permissions_replace(
        &mut self,
        start: VirtAddr,
        size: usize,
        permissions: MappingPermissions,
        populate: bool,
        backend: MappingOperation,
        replace: bool,
    ) -> StarryResult {
        self.map_with_permissions_mode(
            start,
            size,
            permissions,
            populate,
            backend,
            MappingPublication::new(replace),
        )
    }

    /// Maps a region with one prepared metadata publication policy. Keeping
    /// replacement, huge-page advice, and VMA lock policy in one value avoids
    /// independently publishing fields that describe the same mapping.
    pub(crate) fn map_with_permissions_publication(
        &mut self,
        start: VirtAddr,
        size: usize,
        permissions: MappingPermissions,
        populate: bool,
        backend: MappingOperation,
        publication: MappingPublication,
    ) -> StarryResult {
        self.map_with_permissions_mode(start, size, permissions, populate, backend, publication)
    }

    /// Installs the duplicate created by Linux's `mremap(old_size == 0)`
    /// special case while preserving the source VMA's THP advice in the same
    /// mapping receipt.
    pub(crate) fn map_mremap_duplicate(
        &mut self,
        start: VirtAddr,
        size: usize,
        permissions: MappingPermissions,
        backend: MappingOperation,
        publication: MappingPublication,
    ) -> StarryResult {
        self.map_with_permissions_mode(start, size, permissions, false, backend, publication)
    }

    /// Maps a region while retaining the maximum permission envelope allowed
    /// by the original file/VM policy.  `mprotect` may lower permissions and
    /// later restore them only inside this envelope; the current PTE flags
    /// alone are not sufficient to express that Linux invariant.
    pub fn map_with_permissions(
        &mut self,
        start: VirtAddr,
        size: usize,
        permissions: MappingPermissions,
        populate: bool,
        backend: MappingOperation,
    ) -> StarryResult {
        self.map_with_permissions_mode(
            start,
            size,
            permissions,
            populate,
            backend,
            MappingPublication::new(false),
        )
    }

    fn map_with_permissions_mode(
        &mut self,
        start: VirtAddr,
        size: usize,
        permissions: MappingPermissions,
        populate: bool,
        backend: MappingOperation,
        publication: MappingPublication,
    ) -> StarryResult {
        if !populate && publication.optional_prefault {
            let lazy_backend = backend.clone();
            let outcome = self.map_with_permissions_mode_classified(
                start,
                size,
                permissions,
                true,
                backend,
                publication,
            );
            return match outcome {
                Err(StarryError::NoMemory) if !self.mutation_gate.needs_repair() => {
                    // The failed unpublished transaction restored its complete
                    // preimage. A published TLB obligation is an Ok outcome and
                    // must never enter this retry branch.
                    self.map_with_permissions_mode_classified(
                        start,
                        size,
                        permissions,
                        false,
                        lazy_backend,
                        publication,
                    )?
                    .into_result()
                }
                result => result?.into_result(),
            };
        }
        self.map_with_permissions_mode_classified(
            start,
            size,
            permissions,
            populate,
            backend,
            publication,
        )?
        .into_result()
    }

    fn map_with_permissions_mode_classified(
        &mut self,
        start: VirtAddr,
        size: usize,
        permissions: MappingPermissions,
        populate: bool,
        backend: MappingOperation,
        publication: MappingPublication,
    ) -> StarryResult<AddressSpaceMutationOutcome> {
        let MappingPublication {
            replace,
            optional_prefault: _,
            populate_thp,
            huge_page_advice,
            lock_mode,
            advice_policy,
            memlock_limit,
        } = publication;
        self.validate_region(start, size)?;
        if !permissions.maximum.contains(permissions.current) {
            return Err(StarryError::PermissionDenied);
        }
        let range =
            VirtAddrRange::try_from_start_size(start, size).ok_or(StarryError::InvalidInput)?;
        let mut mutation = prepare_mapping_publication_mutation(
            &self.mutation_gate,
            self.id,
            &self.tlb_targets,
            start,
            size,
            replace,
        );
        self.mutation_gate
            .validate_publish_preconditions(&mutation)
            .map_err(Self::map_unpublished_mutation_error)?;
        // Count the old VSS before the persistent root performs replacement. This is
        // metadata only and therefore cannot make a failed map visible.
        let removed_pages = if replace {
            self.vma_root
                .iter_entries()
                .filter(|entry| entry.start() < range.end && entry.end() > range.start)
                .try_fold(0u64, |pages, entry| {
                    let lo = entry.start().max(range.start);
                    let hi = entry.end().min(range.end);
                    let fragment = hi.checked_sub_addr(lo).ok_or(StarryError::InvalidInput)?;
                    pages
                        .checked_add((fragment / PAGE_SIZE_4K) as u64)
                        .ok_or(StarryError::InvalidInput)
                })?
        } else {
            0
        };
        let mapping_preimage = self.capture_mapping_preimage(range)?;
        // A successful non-replacing map starts with no overlapping VMA
        // or resident leaves. Only replacements need identity comparisons.
        let graph_preimage = replace
            .then(|| self.capture_mapping_graph_snapshot(&[range]))
            .transpose()?;
        let population_rollback = (populate && !replace && backend.is_private_anonymous())
            .then(|| MappingMutationContext::for_anonymous_population(size))
            .transpose()?;
        let retire_epoch = mutation
            .receipt()
            .base_epoch
            .checked_next()
            .ok_or(StarryError::BadState)?;
        let mut retired_owners = replace
            .then(|| self.prepare_retired_mapping_owners(range))
            .transpose()?;
        let mut page_table_reclaims = if replace {
            self.prepare_page_table_reclaims(&[range])?
        } else {
            MappingMutationContext::for_published_mutation(0)?
        };

        // Keep the identities of shared memfd VMAs so their writable-count
        // side band can be recomputed only after the replacement commits.  A
        // event before the VMA/PTE apply would make an allocation failure
        // externally visible despite the old mapping being restored.
        let touched_memfds = if replace {
            crate::syscall::memfd_collect_metas_touching_mprotect_range(self, start, size)
        } else {
            Vec::new()
        };

        let map_materialization = match self.apply_mapping_unpublished(
            range,
            permissions,
            &backend,
            huge_page_advice,
            lock_mode,
            advice_policy,
            memlock_limit,
            replace,
            &mut page_table_reclaims,
        ) {
            Ok(materialization) => materialization,
            Err(error) => {
                if let Some(owners) = retired_owners.take() {
                    self.park_retired_mapping_owners(retire_epoch, owners);
                }
                self.park_page_table_reclaims(retire_epoch, page_table_reclaims);
                return self
                    .abort_unpublished_parked_mapping_mutation(
                        range,
                        mapping_preimage,
                        replace.then_some(retire_epoch),
                        error,
                    )
                    .map(|()| AddressSpaceMutationOutcome::Complete);
            }
        };
        if let Some(owners) = retired_owners.take() {
            self.park_retired_mapping_owners(retire_epoch, owners);
        }
        self.park_page_table_reclaims(retire_epoch, page_table_reclaims);
        if removed_pages != 0
            && let Err(error) = self.detach_mapping_slots(range)
        {
            return self
                .abort_unpublished_parked_mapping_mutation(
                    range,
                    mapping_preimage,
                    replace.then_some(retire_epoch),
                    error,
                )
                .map(|()| AddressSpaceMutationOutcome::Complete);
        }
        if let Err(error) = self.publish_prepared_pte_owners(&backend, range, &map_materialization)
        {
            return self
                .abort_unpublished_parked_mapping_mutation(
                    range,
                    mapping_preimage,
                    replace.then_some(retire_epoch),
                    error,
                )
                .map(|()| AddressSpaceMutationOutcome::Complete);
        }
        let abort = |space: &mut Self, error| {
            // No pre-existing leaves or parked owners in this case. Drain
            // even unpublished PTEs before the normal preimage restore drops
            // the slots, VMA and accounting. Never retry after failed undo.
            if let Some(context) = population_rollback
                && backend
                    .rollback_anonymous_population(range, &mut space.pt, context)
                    .is_err()
            {
                space.mutation_gate.mark_needs_repair();
                return Err(StarryError::BadState);
            }
            space
                .abort_unpublished_parked_mapping_mutation(
                    range,
                    mapping_preimage,
                    replace.then_some(retire_epoch),
                    error,
                )
                .map(|()| AddressSpaceMutationOutcome::Complete)
        };
        if populate
            && let Err(populate_error) =
                self.populate_new_mapping(range, permissions.current, populate_thp)
        {
            return abort(self, populate_error);
        }
        mutation.set_vma_delta(VmaDelta {
            inserted: 1,
            removed: u32::try_from(removed_pages).unwrap_or(u32::MAX),
            ..VmaDelta::default()
        });
        self.vm_stat.on_map((size / PAGE_SIZE_4K) as u64);
        if removed_pages != 0 {
            self.vm_stat.on_unmap(removed_pages);
        }
        let delta = if let Some(before) = graph_preimage {
            self.set_mapping_graph_receipt_delta(&mut mutation, &before, &[range])
        } else {
            self.set_fresh_mapping_receipt_delta(&mut mutation, range)
        };
        if let Err(error) = delta {
            return abort(self, error);
        }
        match self.commit_mutation_classified(mutation) {
            Ok(()) => {
                if replace {
                    self.release_retired_mapping_owners(retire_epoch);
                    crate::syscall::memfd_resync_shared_writable_counts_after_mprotect(
                        self,
                        &touched_memfds,
                    );
                } else {
                    crate::syscall::memfd_on_after_map(self, start);
                }
                Ok(AddressSpaceMutationOutcome::Complete)
            }
            Err(CommitMutationError::PublishedPendingTlb(error)) => {
                if replace {
                    crate::syscall::memfd_resync_shared_writable_counts_after_mprotect(
                        self,
                        &touched_memfds,
                    );
                } else {
                    crate::syscall::memfd_on_after_map(self, start);
                }
                Ok(AddressSpaceMutationOutcome::PublishedPendingTlb(error))
            }
            Err(CommitMutationError::Unpublished(error)) => abort(self, error),
        }
    }

    /// Every present slot in a fresh extent is an attachment. Count slots
    /// once and RSS in base pages, even when a failed THP allocation mixes
    /// 4 KiB leaves with PMDs. No post-populate fingerprint array is needed.
    fn set_fresh_mapping_receipt_delta(
        &self,
        mutation: &mut PreparedMutation,
        range: VirtAddrRange,
    ) -> StarryResult {
        let (attached, _, resident) = self.mapping_slot_summary(range)?;
        mutation.set_mapping_delta(MappingDelta {
            attached: u32::try_from(attached).map_err(|_| StarryError::BadState)?,
            detached: 0,
        });
        mutation.set_resident_delta(ResidentPageCounts::default().checked_delta_to(resident)?);
        Ok(())
    }

    /// Retain the outer map transaction across prefix, PMDs and tail. Each
    /// PMD uses the ordinary anonymous fault allocation and publishes its
    /// split deposit and reverse mapping before we advance to the next one.
    fn populate_new_mapping(
        &mut self,
        range: VirtAddrRange,
        flags: MappingFlags,
        populate_thp: bool,
    ) -> StarryResult {
        use ax_memory_addr::PAGE_SIZE_2M;
        let mut cursor = range.start;
        if populate_thp {
            let first = cursor.align_up(PAGE_SIZE_2M);
            let end = range.end.align_down(PAGE_SIZE_2M);
            if first < end {
                if cursor < first {
                    self.apply_populate_area(cursor, first - cursor, flags, None)?;
                    cursor = first;
                }
                while cursor < end {
                    let next = cursor + PAGE_SIZE_2M;
                    // An empty lower-level table may still occupy this PMD.
                    if self.pt.plan_map_page(cursor, PAGE_SIZE_2M).is_ok() {
                        self.apply_populate_area(cursor, PAGE_SIZE_2M, flags, Some(PAGE_SIZE_2M))?;
                        // On allocation pressure a transparent fault installs
                        // only its first 4 KiB page. Populate the entire rest
                        // of the unit before reporting success to mlock.
                        cursor += self.pt.query(cursor)?.2;
                    }
                    if cursor < next {
                        self.apply_populate_area(cursor, next - cursor, flags, None)?;
                        cursor = next;
                    }
                }
            }
        }
        if cursor < range.end {
            self.apply_populate_area(cursor, range.end - cursor, flags, None)?;
        }
        Ok(())
    }

    /// Applies backend population and its typed MappingSlot/rmap owners without
    /// publishing an epoch or external event. The caller owns the retained
    /// mapping preimage until the surrounding mutation commits.
    fn apply_populate_area(
        &mut self,
        mut start: VirtAddr,
        size: usize,
        access_flags: MappingFlags,
        resident_leaf_size: Option<usize>,
    ) -> StarryResult<usize> {
        self.validate_region(start, size)?;
        let end = start.checked_add(size).ok_or(StarryError::InvalidInput)?;
        let mut populated = 0usize;

        loop {
            let area_end = {
                let Some(entry) = self.vma_root.lookup_entry(start) else {
                    break;
                };
                let entry_end = entry.end();
                let range = VirtAddrRange::new(start, entry_end.min(end));
                let flags = entry.rights();
                let backend = entry.operation_clone();
                let request = if let Some(leaf_size) = resident_leaf_size {
                    PopulateRequest::fault(range, leaf_size, start, FaultFallback::BasePage)?
                } else {
                    PopulateRequest::area(range, backend.page_size())?
                };
                let materialization =
                    backend.populate(self.id, request, flags, access_flags, &mut self.pt)?;
                let publication =
                    self.publish_prepared_pte_owners(&backend, range, &materialization)?;
                populated = populated
                    .checked_add(publication.satisfied_pages)
                    .ok_or(StarryError::NoMemory)?;
                entry_end
            };
            start = area_end;
            assert!(start.is_aligned_4k());
            if start >= end {
                break;
            }
        }

        if start < end {
            // If the area is not fully mapped, we return ENOMEM.
            return Err(StarryError::NoMemory);
        }

        Ok(populated)
    }

    /// Only a hint for a faultable copy after checking VMA permissions under
    /// this same guard. A stale translation or a pending repair must go
    /// through the regular fault path, even when the new PTE is writable.
    pub(super) fn user_buffer_ready(
        &self,
        start: VirtAddr,
        len: usize,
        access: MappingFlags,
    ) -> bool {
        !self.mutation_gate.needs_repair()
            && self.pending_tlb_obligations() == 0
            && VirtAddrRange::try_from_start_size(start, len)
                .is_some_and(|r| self.materialized_range_satisfies_access(r, access))
    }

    /// Returns whether every materialized leaf in `range` already permits the
    /// requested user access.
    ///
    /// This is a software page-table check under the address-space mutex, so it
    /// is the architecture-independent fallback for CPUs without a cheap user
    /// translation probe.  It deliberately requires `USER` even though
    /// `UserAccessIntent` only carries read/write intent.  A present supervisor
    /// mapping must never make a user-copy preparation succeed.
    fn materialized_range_satisfies_access(
        &self,
        range: VirtAddrRange,
        access_flags: MappingFlags,
    ) -> bool {
        let required = access_flags | MappingFlags::USER;
        let mut cursor = range.start;
        while cursor < range.end {
            let Ok((_, flags, leaf_size)) = self.pt.query(cursor) else {
                return false;
            };
            if leaf_size < PAGE_SIZE_4K || !leaf_size.is_power_of_two() || !flags.contains(required)
            {
                return false;
            }
            let Some(leaf_end) = cursor.align_down(leaf_size).checked_add(leaf_size) else {
                return false;
            };
            if leaf_end <= cursor {
                return false;
            }
            cursor = leaf_end.min(range.end);
        }
        true
    }

    /// Populates an already-published area with physical frames.
    pub fn populate_area(
        &mut self,
        start: VirtAddr,
        size: usize,
        access_flags: MappingFlags,
    ) -> StarryResult {
        self.populate_area_for_access(start, size, access_flags, None)
    }

    fn populate_area_for_access(
        &mut self,
        start: VirtAddr,
        size: usize,
        access_flags: MappingFlags,
        resident_leaf_size: Option<usize>,
    ) -> StarryResult {
        self.populate_area_for_access_classified(start, size, access_flags, resident_leaf_size)?
            .into_result()
    }

    fn populate_area_for_access_classified(
        &mut self,
        start: VirtAddr,
        size: usize,
        access_flags: MappingFlags,
        resident_leaf_size: Option<usize>,
    ) -> StarryResult<AddressSpaceMutationOutcome> {
        let range =
            VirtAddrRange::try_from_start_size(start, size).ok_or(StarryError::InvalidInput)?;
        self.validate_region(start, size)?;
        self.restore_swapped_range(range)?;
        if (resident_leaf_size.is_some() || self.can_access_range(start, size, access_flags))
            && self.materialized_range_satisfies_access(range, access_flags)
        {
            return Ok(AddressSpaceMutationOutcome::Complete);
        }
        let preimage = self.capture_mapping_preimage(range)?;
        let graph_preimage = self.capture_mapping_graph_snapshot(&[range])?;
        let mut mutation = self.prepare_mutation_range(start, size);
        let retire_epoch = mutation
            .receipt()
            .base_epoch
            .checked_next()
            .ok_or(StarryError::BadState)?;
        let retired_owners = (!graph_preimage.slots.is_empty())
            .then(|| self.prepare_retired_mapping_owners(range))
            .transpose()?;
        let populated =
            match self.apply_populate_area(start, size, access_flags, resident_leaf_size) {
                Ok(populated) => populated,
                Err(populate_error) => {
                    if self.restore_mapping_preimage(range, preimage).is_err() {
                        return Err(StarryError::BadState);
                    }
                    return Err(populate_error);
                }
            };

        mutation.set_pte_delta(PteDelta {
            mapped: u32::try_from(populated).unwrap_or(u32::MAX),
            ..PteDelta::default()
        });
        if let Err(error) =
            self.set_mapping_graph_receipt_delta(&mut mutation, &graph_preimage, &[range])
        {
            return self
                .abort_unpublished_mapping_mutation(range, preimage, error)
                .map(|()| AddressSpaceMutationOutcome::Complete);
        }
        if let Some(owners) = retired_owners {
            self.park_retired_mapping_owners(retire_epoch, owners);
        }
        match self.commit_mutation_classified(mutation) {
            Ok(()) => {
                self.release_retired_mapping_owners(retire_epoch);
                Ok(AddressSpaceMutationOutcome::Complete)
            }
            Err(CommitMutationError::PublishedPendingTlb(error)) => {
                Ok(AddressSpaceMutationOutcome::PublishedPendingTlb(error))
            }
            Err(CommitMutationError::Unpublished(error)) => self
                .abort_unpublished_parked_mapping_mutation(
                    range,
                    preimage,
                    Some(retire_epoch),
                    error,
                )
                .map(|()| AddressSpaceMutationOutcome::Complete),
        }
    }

    /// Discards the physical pages backing `[start, start+size)` while keeping
    /// the VMA metadata intact (Linux `MADV_DONTNEED` semantics).
    pub fn discard_range(&mut self, start: VirtAddr, size: usize) -> StarryResult {
        self.validate_region(start, size)?;
        let retired_range = VirtAddrRange::from_start_size(start, size);
        let end = start.checked_add(size).ok_or(StarryError::InvalidInput)?;

        let mut frags: alloc::vec::Vec<(VirtAddrRange, MappingOperation)> = alloc::vec::Vec::new();
        frags
            .try_reserve(self.vma_root.len())
            .map_err(|_| StarryError::NoMemory)?;
        let mut covered = start;
        for entry in self.vma_root.iter_entries() {
            if entry.start() >= end {
                break;
            }
            if entry.end() <= start {
                continue;
            }
            let frag_start = entry.start().max(start);
            let frag_end = entry.end().min(end);
            if frag_start > covered {
                return Err(StarryError::NoMemory);
            }
            let backend = entry.operation_clone();
            // Device/linear mappings cannot reconstruct a discarded PTE.
            // External huge-page providers reject a partial-page carve before
            // any split or PTE mutation is published.
            backend.validate_discard_fragment(VirtAddrRange::new(frag_start, frag_end))?;
            frags.push((VirtAddrRange::new(frag_start, frag_end), backend));
            covered = frag_end;
        }
        if covered < end {
            return Err(StarryError::NoMemory);
        }

        let mut mutation = self.prepare_mutation_range(start, size);
        mutation
            .try_reserve_tlb_ranges(2)
            .map_err(|_| StarryError::NoMemory)?;
        let retire_epoch = mutation
            .receipt()
            .base_epoch
            .checked_next()
            .ok_or(StarryError::BadState)?;
        let splits = self.apply_partial_huge_splits(retired_range)?;
        for index in 0..splits.len() {
            let split = &splits[index];
            let Some(tlb_range) =
                TlbRange::new(split.installed.block_vaddr(), split.installed.block_size())
            else {
                return self.abort_unpublished_huge_splits(splits, StarryError::BadState);
            };
            mutation.add_tlb_range(tlb_range);
        }
        if frags
            .iter()
            .any(|(range, backend)| !backend.validate_unmap_range(*range, &self.pt))
        {
            return self.abort_unpublished_huge_splits(splits, StarryError::OperationNotSupported);
        }

        let preimage = match self.capture_mapping_preimage(retired_range) {
            Ok(preimage) => preimage,
            Err(error) => return self.abort_unpublished_huge_splits(splits, error),
        };
        let retired_owners = match self.prepare_retired_mapping_owners(retired_range) {
            Ok(owners) => owners,
            Err(error) => {
                return self.abort_unpublished_split_mapping_mutation(
                    retired_range,
                    preimage,
                    None,
                    splits,
                    error,
                );
            }
        };
        let mut page_table_reclaims = match self.prepare_page_table_reclaims(&[retired_range]) {
            Ok(reclaims) => reclaims,
            Err(error) => {
                return self.abort_unpublished_split_mapping_mutation(
                    retired_range,
                    preimage,
                    None,
                    splits,
                    error,
                );
            }
        };
        let Ok((detached_slots, retired_pages, retired_resident)) =
            self.mapping_slot_summary(retired_range)
        else {
            return self.abort_unpublished_split_mapping_mutation(
                retired_range,
                preimage,
                None,
                splits,
                StarryError::BadState,
            );
        };
        let split_slots = splits.iter().try_fold(0usize, |slots, split| {
            slots.checked_add(split.child_slots.len().saturating_sub(1))
        });
        let Some(split_slots) = split_slots else {
            return self.abort_unpublished_split_mapping_mutation(
                retired_range,
                preimage,
                None,
                splits,
                StarryError::BadState,
            );
        };

        self.forget_swap_range(retired_range);
        for (range, backend) in frags {
            if let Err(error) = backend.unmap_range(range, &mut page_table_reclaims, &mut self.pt) {
                self.park_retired_mapping_owners(retire_epoch, retired_owners);
                self.park_page_table_reclaims(retire_epoch, page_table_reclaims);
                return self.abort_unpublished_split_mapping_mutation(
                    retired_range,
                    preimage,
                    Some(retire_epoch),
                    splits,
                    error,
                );
            }
        }
        self.park_retired_mapping_owners(retire_epoch, retired_owners);
        self.park_page_table_reclaims(retire_epoch, page_table_reclaims);
        if let Err(error) = self.detach_mapping_slots(retired_range) {
            return self.abort_unpublished_split_mapping_mutation(
                retired_range,
                preimage,
                Some(retire_epoch),
                splits,
                error,
            );
        }
        mutation.set_pte_delta(PteDelta {
            unmapped: u32::try_from(retired_pages).unwrap_or(u32::MAX),
            ..PteDelta::default()
        });
        mutation.set_mapping_delta(MappingDelta {
            attached: u32::try_from(split_slots).unwrap_or(u32::MAX),
            detached: u32::try_from(detached_slots).unwrap_or(u32::MAX),
        });
        mutation.set_resident_delta(retired_resident.checked_negated_delta()?);

        match self.commit_mutation_classified(mutation) {
            Ok(()) => {
                self.release_retired_mapping_owners(retire_epoch);
                Ok(())
            }
            Err(CommitMutationError::PublishedPendingTlb(error)) => Err(error),
            Err(CommitMutationError::Unpublished(error)) => self
                .abort_unpublished_split_mapping_mutation(
                    retired_range,
                    preimage,
                    Some(retire_epoch),
                    splits,
                    error,
                ),
        }
    }

    /// Marks exclusive private-anonymous PageObjects as lazily free.
    ///
    /// The PageObject is the sole mark owner.  Writable leaves are protected
    /// in the same receipt so a later store faults and changes `LazyFree` back
    /// to `Present` before write permission is republished.  COW-shared pages
    /// are intentionally skipped: a mapping-local hint must not mark another
    /// process's shared PageObject reclaimable.
    pub fn mark_lazy_free(&mut self, start: VirtAddr, size: usize) -> StarryResult {
        self.validate_region(start, size)?;
        let end = start.checked_add(size).ok_or(StarryError::InvalidInput)?;
        let mut covered = start;
        for entry in self.vma_root.iter_entries() {
            if entry.start() >= end {
                break;
            }
            if entry.end() <= start {
                continue;
            }
            let fragment_start = entry.start().max(start);
            if fragment_start > covered {
                return Err(StarryError::NoMemory);
            }
            if !entry.operation().is_private_anonymous() {
                return Err(StarryError::InvalidInput);
            }
            covered = entry.end().min(end);
        }
        if covered < end {
            return Err(StarryError::NoMemory);
        }

        let range = VirtAddrRange::from_start_size(start, size);
        let mut candidates = Vec::new();
        candidates
            .try_reserve(self.mapping_slots_overlapping(range).count())
            .map_err(|_| StarryError::NoMemory)?;
        for (_, slot) in self.mapping_slots_overlapping(range) {
            // Image-owned zero backing has no allocation to reclaim. Marking
            // its reusable source-local object Retired would poison refaults.
            if slot.page_order != PageOrder::BASE
                || slot.page.mapping_refs() != 1
                || slot.resident_kind() != Some(RssKind::Anon)
            {
                continue;
            }
            match slot.page.state() {
                PageState::LazyFree => continue,
                PageState::Present => {}
                PageState::Reserved
                | PageState::Evicting
                | PageState::Writeback
                | PageState::Retired => return Err(StarryError::ResourceBusy),
            }
            let (paddr, flags, page_size) = self.pt.query(slot.va)?;
            if slot.mapped_paddr() != Some(paddr) || page_size != PAGE_SIZE_4K {
                return Err(StarryError::BadState);
            }
            candidates.push((slot.va, paddr, flags, slot.page.clone()));
        }
        if candidates.is_empty() {
            return Ok(());
        }

        let mut mutation = self.prepare_mutation_range(start, size);
        let pt = &mut self.pt;
        let stripes = self.pte_domain.lock_range(range);
        let mut protected = 0usize;
        for &(va, paddr, flags, _) in &candidates {
            if !flags.contains(MappingFlags::WRITE) {
                continue;
            }
            // The ordered stripe cursor borrows only the lock domain; the
            // page table remains exclusively borrowed throughout apply.
            if pt
                .remap_page(va, paddr, flags - MappingFlags::WRITE)
                .is_err()
            {
                for &(old_va, old_paddr, old_flags, _) in candidates.iter().rev() {
                    if old_flags.contains(MappingFlags::WRITE) {
                        // Covered by the same stripe cursor.
                        let _ = pt.remap_page(old_va, old_paddr, old_flags);
                    }
                }
                return Err(StarryError::BadState);
            }
            protected += 1;
        }
        drop(stripes);

        for (marked, (_, _, _, page)) in candidates.iter().enumerate() {
            if !page.mark_lazy_free() {
                for (_, _, _, marked_page) in candidates[..marked].iter().rev() {
                    let _ = marked_page.clear_lazy_free();
                }
                let pt = &mut self.pt;
                let _stripes = self.pte_domain.lock_range(range);
                for &(va, paddr, flags, _) in &candidates {
                    if flags.contains(MappingFlags::WRITE) {
                        // Covered by the ordered stripe cursor.
                        let _ = pt.remap_page(va, paddr, flags);
                    }
                }
                return Err(StarryError::ResourceBusy);
            }
        }

        mutation.set_pte_delta(PteDelta {
            protected: u32::try_from(protected).unwrap_or(u32::MAX),
            ..PteDelta::default()
        });
        match self.commit_mutation_classified(mutation) {
            Ok(()) => {
                lifecycle::request_lazy_free_reclaim();
                Ok(())
            }
            Err(CommitMutationError::PublishedPendingTlb(error)) => {
                // The LazyFree state is already visible even though detached
                // owners remain quarantined for the outstanding shootdown.
                lifecycle::request_lazy_free_reclaim();
                Err(error)
            }
            Err(CommitMutationError::Unpublished(error)) => {
                for (_, _, _, page) in candidates.iter().rev() {
                    if !page.clear_lazy_free() {
                        self.mutation_gate.mark_needs_repair();
                        return Err(StarryError::BadState);
                    }
                }
                let pt = &mut self.pt;
                let _stripes = self.pte_domain.lock_range(range);
                for &(va, paddr, flags, _) in &candidates {
                    if flags.contains(MappingFlags::WRITE)
                        && pt.remap_page(va, paddr, flags).is_err()
                    {
                        self.mutation_gate.mark_needs_repair();
                        return Err(StarryError::BadState);
                    }
                }
                Err(error)
            }
        }
    }

    /// Reclaims up to `limit` exclusive anonymous pages previously marked by
    /// `MADV_FREE`.  Each detached PTE uses the ordinary discard receipt, so
    /// the PageObject cannot reach `Retired` until the active-CPU TLB request
    /// has completed and its reverse mapping is gone.
    pub(crate) fn reclaim_lazy_free_pages(&mut self, limit: usize) -> StarryResult<usize> {
        if limit == 0 {
            return Ok(0);
        }
        let mut reclaimed = 0;
        let mut cursor = None;
        while reclaimed < limit {
            let eligible = |(key, slot): (&MappingSlotKey, &Arc<MappingSlot>)| {
                (slot.page_order == PageOrder::BASE
                    && slot.page.state() == PageState::LazyFree
                    && slot.page.mapping_refs() == 1)
                    .then(|| (*key, slot.page.clone()))
            };
            let candidate = if let Some(after) = cursor {
                self.mapping_slots
                    .range((
                        core::ops::Bound::Excluded(after),
                        core::ops::Bound::Unbounded,
                    ))
                    .find_map(eligible)
            } else {
                self.mapping_slots.iter().find_map(eligible)
            };
            let Some((key, page)) = candidate else {
                break;
            };
            cursor = Some(key);
            let Some(entry) = self.vma_root.lookup_entry(key.va) else {
                return Err(StarryError::BadState);
            };
            if !entry.operation().is_private_anonymous() {
                return Err(StarryError::BadState);
            }
            let still_reclaimable = self.mapping_slots.get(&key).is_some_and(|slot| {
                Arc::ptr_eq(&slot.page, &page)
                    && page.state() == PageState::LazyFree
                    && page.mapping_refs() == 1
            });
            if !still_reclaimable {
                continue;
            }
            self.discard_range(key.va, PAGE_SIZE_4K)?;
            if !page.rmap.is_empty()
                || page.mapping_refs() != 0
                || !page.transition(PageState::LazyFree, PageState::Retired)
            {
                self.mutation_gate.mark_needs_repair();
                return Err(StarryError::BadState);
            }
            reclaimed += 1;
        }
        Ok(reclaimed)
    }

    /// Removes mappings within the specified virtual address range.
    ///
    /// Returns an error if the address range is out of the address space or not
    /// aligned.
    pub fn unmap(&mut self, start: VirtAddr, size: usize) -> StarryResult {
        self.unmap_classified(start, size)?.into_result()
    }

    /// Outcome-aware counterpart to [`Self::unmap`].  The returned pending
    /// error means that the VMA/PTE/rmap removal is already published; callers
    /// must not restore the old mapping or skip their corresponding ownership
    /// index update.
    pub(crate) fn unmap_outcome(
        &mut self,
        start: VirtAddr,
        size: usize,
    ) -> StarryResult<AddressSpaceMutationOutcome> {
        self.unmap_classified(start, size)
    }

    fn unmap_classified(
        &mut self,
        start: VirtAddr,
        size: usize,
    ) -> StarryResult<AddressSpaceMutationOutcome> {
        self.validate_region(start, size)?;
        let range = VirtAddrRange::from_start_size(start, size);
        let before_vmas = self.vma_root.len();
        // Memfd's writable-map counter is a side-band fact derived from the
        // VMA tree.  Prepare its delta while the old metadata is still
        // visible, but publish it only after the VMA/PTE transaction below.
        let memfd_deltas = crate::syscall::memfd_prepare_aspace_unmap_deltas(self, start, size);
        let mut mutation = self.prepare_mutation_range(start, size);
        let retire_epoch = mutation
            .receipt()
            .base_epoch
            .checked_next()
            .ok_or(StarryError::BadState)?;
        mutation
            .try_reserve_tlb_ranges(2)
            .map_err(|_| StarryError::NoMemory)?;
        let splits = self.apply_partial_huge_splits(range)?;
        for index in 0..splits.len() {
            let split = &splits[index];
            let Some(tlb_range) =
                TlbRange::new(split.installed.block_vaddr(), split.installed.block_size())
            else {
                return self
                    .abort_unpublished_huge_splits(splits, StarryError::BadState)
                    .map(|()| AddressSpaceMutationOutcome::Complete);
            };
            mutation.add_tlb_range(tlb_range);
        }
        let preimage = match self.capture_mapping_preimage(range) {
            Ok(preimage) => preimage,
            Err(error) => {
                return self
                    .abort_unpublished_huge_splits(splits, error)
                    .map(|()| AddressSpaceMutationOutcome::Complete);
            }
        };
        let retired_owners = match self.prepare_retired_mapping_owners(range) {
            Ok(owners) => owners,
            Err(error) => {
                return self
                    .abort_unpublished_huge_splits(splits, error)
                    .map(|()| AddressSpaceMutationOutcome::Complete);
            }
        };
        let mut page_table_reclaims = match self.prepare_page_table_reclaims(&[range]) {
            Ok(reclaims) => reclaims,
            Err(error) => {
                return self
                    .abort_unpublished_split_mapping_mutation(range, preimage, None, splits, error)
                    .map(|()| AddressSpaceMutationOutcome::Complete);
            }
        };
        let Ok((detached_slots, detached_resident_pages, detached_resident)) =
            self.mapping_slot_summary(range)
        else {
            return self
                .abort_unpublished_huge_splits(splits, StarryError::BadState)
                .map(|()| AddressSpaceMutationOutcome::Complete);
        };
        let split_slots = splits.iter().try_fold(0usize, |slots, split| {
            slots.checked_add(split.child_slots.len().saturating_sub(1))
        });
        let Some(split_slots) = split_slots else {
            return self
                .abort_unpublished_huge_splits(splits, StarryError::BadState)
                .map(|()| AddressSpaceMutationOutcome::Complete);
        };

        // Account only the mapped intersections removed by this transaction.
        let mut removed_pages = 0u64;
        self.vma_root.for_each_overlapping_entry(range, |entry| {
            let lo = entry.start().max(range.start);
            let hi = entry.end().min(range.end);
            removed_pages += ((hi - lo) / PAGE_SIZE_4K) as u64;
            true
        });

        if let Err(error) = self.apply_unmap_unpublished(range, &mut page_table_reclaims) {
            self.park_retired_mapping_owners(retire_epoch, retired_owners);
            self.park_page_table_reclaims(retire_epoch, page_table_reclaims);
            return self
                .abort_unpublished_split_mapping_mutation(
                    range,
                    preimage,
                    Some(retire_epoch),
                    splits,
                    error,
                )
                .map(|()| AddressSpaceMutationOutcome::Complete);
        }
        self.park_retired_mapping_owners(retire_epoch, retired_owners);
        self.park_page_table_reclaims(retire_epoch, page_table_reclaims);
        if let Err(error) = self.detach_mapping_slots(range) {
            return self
                .abort_unpublished_split_mapping_mutation(
                    range,
                    preimage,
                    Some(retire_epoch),
                    splits,
                    error,
                )
                .map(|()| AddressSpaceMutationOutcome::Complete);
        }
        mutation.set_pte_delta(PteDelta {
            unmapped: u32::try_from(detached_resident_pages).unwrap_or(u32::MAX),
            ..PteDelta::default()
        });
        mutation.set_mapping_delta(MappingDelta {
            attached: u32::try_from(split_slots).unwrap_or(u32::MAX),
            detached: u32::try_from(detached_slots).unwrap_or(u32::MAX),
        });
        mutation.set_resident_delta(detached_resident.checked_negated_delta()?);
        self.vm_stat.on_unmap(removed_pages);
        let after_vmas = self.vma_root.len();
        mutation.set_vma_delta(VmaDelta {
            removed: u32::try_from(before_vmas.saturating_sub(after_vmas)).unwrap_or(u32::MAX),
            split: u32::try_from(after_vmas.saturating_sub(before_vmas)).unwrap_or(u32::MAX),
            ..VmaDelta::default()
        });
        match self.commit_mutation_classified(mutation) {
            Ok(()) => {
                self.release_retired_mapping_owners(retire_epoch);
                crate::syscall::memfd_apply_shared_writable_deltas(&memfd_deltas);
                Ok(AddressSpaceMutationOutcome::Complete)
            }
            Err(CommitMutationError::PublishedPendingTlb(error)) => {
                crate::syscall::memfd_apply_shared_writable_deltas(&memfd_deltas);
                Ok(AddressSpaceMutationOutcome::PublishedPendingTlb(error))
            }
            Err(CommitMutationError::Unpublished(error)) => self
                .abort_unpublished_split_mapping_mutation(
                    range,
                    preimage,
                    Some(retire_epoch),
                    splits,
                    error,
                )
                .map(|()| AddressSpaceMutationOutcome::Complete),
        }
    }

    fn prepare_moved_slots(
        &mut self,
        moved_pages: &[MovedPage],
        target_mapping: MappingId,
    ) -> StarryResult<Vec<PreparedMovedSlot>> {
        let mut prepared = Vec::new();
        prepared
            .try_reserve(moved_pages.len())
            .map_err(|_| StarryError::NoMemory)?;

        for moved in moved_pages {
            let source_key = MappingSlotKey {
                space_id: self.id,
                va: moved.src_va,
            };
            let target_slot_va = match moved.destination {
                MovedPageDestination::SourceOwner => moved.dst_va,
                MovedPageDestination::TargetOwner { slot_va } => slot_va,
            };
            let target_key = MappingSlotKey {
                space_id: self.id,
                va: target_slot_va,
            };
            if matches!(moved.destination, MovedPageDestination::SourceOwner)
                && prepared.iter().any(|entry| {
                    matches!(
                        entry,
                        PreparedMovedSlot::Relocate {
                            target_key: existing,
                            ..
                        } if *existing == target_key
                    )
                })
            {
                return Err(StarryError::BadState);
            }
            let source = self
                .mapping_slots
                .get(&source_key)
                .cloned()
                .ok_or(StarryError::BadState)?;
            let page_order = moved
                .page_size
                .trailing_zeros()
                .checked_sub(PAGE_SIZE_4K.trailing_zeros())
                .and_then(|order| u8::try_from(order).ok())
                .map(PageOrder::new)
                .ok_or(StarryError::BadState)?;
            let frame_start = source.page.frame().paddr().as_usize();
            let frame_end = frame_start
                .checked_add(source.page.frame().size())
                .ok_or(StarryError::BadState)?;
            let leaf_start = moved.paddr.as_usize();
            let leaf_end = leaf_start
                .checked_add(moved.page_size)
                .ok_or(StarryError::BadState)?;
            if source.state() != SlotState::Present
                || source.mm_id != self.id
                || source.va != moved.src_va
                || source.page_order != page_order
                || source.mapped_paddr() != Some(moved.paddr)
                || leaf_start < frame_start
                || leaf_end > frame_end
                || (page_order != PageOrder::BASE && !source.has_huge_split_deposit())
            {
                return Err(StarryError::BadState);
            }

            match moved.destination {
                MovedPageDestination::SourceOwner => {
                    let replacement = MappingSlot::new_with_frame_offset(
                        target_mapping,
                        self.id,
                        moved.dst_va,
                        page_order,
                        source.page.clone(),
                        source.frame_offset(),
                        source.resident_kind(),
                    )
                    .ok_or(StarryError::BadState)?;
                    let replacement = if page_order == PageOrder::BASE {
                        replacement
                    } else {
                        replacement
                            .attach_huge_split_deposit(self.pt.prepare_huge_split(moved.dst_va)?)?
                    };
                    prepared.push(PreparedMovedSlot::Relocate {
                        source_key,
                        target_key,
                        source,
                        replacement: Arc::new(replacement),
                    });
                }
                MovedPageDestination::TargetOwner { .. } => {
                    prepared.push(PreparedMovedSlot::DetachSource {
                        source_key,
                        target_key,
                        source,
                    });
                }
            }
        }
        Ok(prepared)
    }

    fn publish_moved_slots(&mut self, prepared: Vec<PreparedMovedSlot>) -> StarryResult {
        for entry in prepared {
            match entry {
                PreparedMovedSlot::Relocate {
                    source_key,
                    target_key,
                    source,
                    replacement,
                } => {
                    if self.mapping_slots.contains_key(&target_key) {
                        return Err(StarryError::BadState);
                    }
                    let removed = self
                        .mapping_slots
                        .remove(&source_key)
                        .ok_or(StarryError::BadState)?;
                    if !Arc::ptr_eq(&removed, &source) {
                        self.mapping_slots.insert(source_key, removed);
                        return Err(StarryError::BadState);
                    }
                    if let Err(error) = source.relocate_to(&replacement) {
                        let restored = source.state() == SlotState::Present
                            && self
                                .mapping_slots
                                .insert(source_key, source.clone())
                                .is_none();
                        if !restored || error == MappingGraphError::RollbackFailed {
                            self.mutation_gate.mark_needs_repair();
                        }
                        return Err(match error {
                            MappingGraphError::ResourceExhausted => StarryError::NoMemory,
                            _ => StarryError::BadState,
                        });
                    }
                    if self.mapping_slots.insert(target_key, replacement).is_some() {
                        // `&mut self` and the pre-insertion check make this
                        // unreachable unless the map itself was already corrupt.
                        self.mutation_gate.mark_needs_repair();
                        return Err(StarryError::BadState);
                    }
                }
                PreparedMovedSlot::DetachSource {
                    source_key,
                    target_key,
                    source,
                } => {
                    let target = self
                        .mapping_slots
                        .get(&target_key)
                        .ok_or(StarryError::BadState)?;
                    if target.state() != SlotState::Present {
                        return Err(StarryError::BadState);
                    }
                    let removed = self
                        .mapping_slots
                        .remove(&source_key)
                        .ok_or(StarryError::BadState)?;
                    if !Arc::ptr_eq(&removed, &source) || !removed.detach() {
                        self.mapping_slots.insert(source_key, removed);
                        return Err(StarryError::BadState);
                    }
                }
            }
        }
        Ok(())
    }

    /// Applies only the materialized PTE portion of a relocation. Metadata,
    /// MappingSlot publication and the epoch receipt belong to the outer
    /// transaction. Pages already materialized at `dst` (shared backends) are
    /// kept, while an empty destination receives the exact source PTE owner.
    fn apply_move_pages(
        &mut self,
        src: VirtAddr,
        dst: VirtAddr,
        size: usize,
    ) -> StarryResult<Vec<MovedPage>> {
        let move_range =
            VirtAddrRange::try_from_start_size(src, size).ok_or(StarryError::InvalidInput)?;
        let dst_range =
            VirtAddrRange::try_from_start_size(dst, size).ok_or(StarryError::InvalidInput)?;
        if move_range.overlaps(dst_range) {
            // The low-level mover walks source leaves while writing the
            // destination.  Overlapping intervals would make a later source
            // lookup observe an already moved leaf (and can duplicate or
            // destroy data), so callers must first perform the explicit
            // overlap-aware mremap preparation.
            return Err(StarryError::InvalidInput);
        }
        self.validate_materialized_leaf_boundaries(src, size)?;
        let source_slots = self.materialized_slots_overlapping(&[move_range])?;
        let mut mapped_pages = alloc::vec::Vec::new();
        mapped_pages
            .try_reserve(source_slots.len())
            .map_err(|_| StarryError::NoMemory)?;
        for (key, slot, occupied_leaf) in source_slots {
            let offset = key.va.checked_sub_addr(src).ok_or(StarryError::BadState)?;
            let dst_va = dst.checked_add(offset).ok_or(StarryError::InvalidInput)?;
            let paddr = occupied_leaf.paddr;
            let flags = occupied_leaf.flags;
            let page_size = occupied_leaf.range.size();
            let expected_size = PAGE_SIZE_4K
                .checked_shl(slot.page_order.get().into())
                .ok_or(StarryError::BadState)?;
            if slot.state() != SlotState::Present
                || slot.va != key.va
                || slot.mm_id != self.id
                || slot.mapped_paddr() != Some(paddr)
                || page_size != expected_size
            {
                return Err(StarryError::BadState);
            }
            if !key.va.is_aligned(page_size) || !dst_va.is_aligned(page_size) {
                return Err(StarryError::OperationNotSupported);
            }
            mapped_pages.push((key.va, dst_va, paddr, flags, page_size));
        }

        let mut moved_pages = alloc::vec::Vec::new();
        moved_pages
            .try_reserve(mapped_pages.len())
            .map_err(|_| StarryError::NoMemory)?;
        let mut move_plans = Vec::<PageTableMovePlan>::new();
        move_plans
            .try_reserve(mapped_pages.len())
            .map_err(|_| StarryError::NoMemory)?;

        // Linux allocates destination PTE/PMD directories before taking the
        // leaf PTL.  Publish the same kind of empty structural deposit here:
        // allocation and loser destruction happen outside every IRQ-saving
        // page-table lock, and no materialized mapping is visible yet.
        for &(_, dst_va, _, _, page_size) in &mapped_pages {
            match self.pt.query_occupied(dst_va) {
                Ok(_) => {}
                Err(PagingError::NotMapped) => {
                    let plan = self.pt.plan_map_page(dst_va, page_size)?;
                    if let Some(deposit) = plan.prepare_path()? {
                        let apply_result = {
                            let _structure = self.pte_domain.lock_structure();
                            self.pt.try_install_map_path(deposit)
                        };
                        if let Err(failure) = apply_result {
                            let (error, deposit) = failure.into_parts();
                            // The deposit owns page-table frames.  It is
                            // intentionally destroyed after the IRQ-saving
                            // structure guard above has gone out of scope.
                            drop(deposit);
                            return Err(error.into());
                        }
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }

        for &(src_va, dst_va, paddr, flags, page_size) in &mapped_pages {
            let plan = self.pt.plan_move_page(src_va, dst_va)?;
            if plan.source_vaddr() != src_va
                || plan.destination_vaddr() != dst_va
                || plan.paddr() != paddr
                || plan.config() != flags
                || plan.page_size() != page_size
            {
                return Err(StarryError::BadState);
            }
            let destination = if plan.destination_is_occupied() {
                let target_size = plan.destination_page_size();
                if target_size < PAGE_SIZE_4K || !target_size.is_power_of_two() {
                    return Err(StarryError::BadState);
                }
                MovedPageDestination::TargetOwner {
                    slot_va: dst_va.align_down(target_size),
                }
            } else {
                MovedPageDestination::SourceOwner
            };
            moved_pages.push(MovedPage {
                src_va,
                dst_va,
                paddr,
                page_size,
                destination,
            });
            move_plans.push(plan);
        }

        // Every fallible allocation and all path publication completed before
        // these IRQ-saving guards.  The generic batch first revalidates every
        // source/destination preimage and only then performs infallible leaf
        // stores, so rollback never allocates or waits for an IPI under PTL.
        let pte_domain = &self.pte_domain;
        let cursor = &mut self.pt;
        let apply_result = {
            let _structure = pte_domain.lock_structure();
            let pte_stripes = pte_domain.lock_ranges(&[move_range, dst_range]);
            debug_assert!(!pte_stripes.stripe_indices().is_empty());
            cursor.try_move_pages_with(&move_plans)
        };
        let applied = apply_result?;
        if applied != moved_pages.len() {
            self.mutation_gate.mark_needs_repair();
            return Err(StarryError::BadState);
        }
        Ok(moved_pages)
    }

    /// Relocates one complete logical mapping under a single epoch receipt.
    /// The target VMA, source metadata, PTEs, rmap slots, RSS and memfd side
    /// bands are prepared from one preimage and become visible together.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mremap_move_transaction(
        &mut self,
        src: VirtAddr,
        src_size: usize,
        target: VirtAddr,
        target_size: usize,
        permissions: MappingPermissions,
        target_backend: MappingOperation,
        huge_page_advice: HugePageAdvice,
        lock_mode: VmaLockMode,
        advice_policy: VmaAdvicePolicy,
        dontunmap: bool,
        replace_target: bool,
        memlock_limit: Option<MemlockLimit>,
    ) -> StarryResult {
        self.validate_region(src, src_size)?;
        self.validate_region(target, target_size)?;
        if !permissions.maximum.contains(permissions.current) {
            return Err(StarryError::PermissionDenied);
        }
        let source_range =
            VirtAddrRange::try_from_start_size(src, src_size).ok_or(StarryError::InvalidInput)?;
        let target_range = VirtAddrRange::try_from_start_size(target, target_size)
            .ok_or(StarryError::InvalidInput)?;
        if source_range.overlaps(target_range) {
            return Err(StarryError::InvalidInput);
        }
        let move_size = src_size.min(target_size);
        let moved_source_range =
            VirtAddrRange::try_from_start_size(src, move_size).ok_or(StarryError::InvalidInput)?;

        let source_page_size = self
            .vma_root
            .lookup_entry(src)
            .map(|entry| entry.operation().page_size())
            .ok_or(StarryError::BadAddress)?;
        let source_replacement =
            dontunmap.then(|| MappingOperation::new_alloc(src, source_page_size, ""));
        let rollback_ranges = [source_range, target_range];
        let tail_range = if src_size > move_size {
            Some(
                VirtAddrRange::try_from_start_size(
                    src.checked_add(move_size)
                        .ok_or(StarryError::InvalidInput)?,
                    src_size - move_size,
                )
                .ok_or(StarryError::InvalidInput)?,
            )
        } else {
            None
        };

        let target_removed_pages = if replace_target {
            self.vma_root
                .iter_entries()
                .filter(|entry| {
                    entry.start() < target_range.end && entry.end() > target_range.start
                })
                .try_fold(0u64, |pages, entry| {
                    let lo = entry.start().max(target_range.start);
                    let hi = entry.end().min(target_range.end);
                    let bytes = hi.checked_sub_addr(lo).ok_or(StarryError::BadState)?;
                    pages
                        .checked_add((bytes / PAGE_SIZE_4K) as u64)
                        .ok_or(StarryError::InvalidInput)
                })?
        } else {
            0
        };
        // Allocate and validate the complete target/source VMA successor
        // before any huge split or PTE mutation. This is the metadata prepare
        // phase of the mremap receipt.
        let target_successor = self.prepare_mapping_successor(
            target_range,
            permissions,
            &target_backend,
            huge_page_advice,
            lock_mode,
            advice_policy,
            replace_target,
        )?;
        let mut final_successor = target_successor.clone();
        if dontunmap {
            final_successor = final_successor
                .without_range(moved_source_range)
                .ok_or(StarryError::BadState)?;
            let replacement = source_replacement.as_ref().ok_or(StarryError::BadState)?;
            let replacement_entry = final_successor
                .prepare_mapping_entry(
                    moved_source_range,
                    permissions.current,
                    permissions.reported,
                    permissions.maximum,
                    huge_page_advice,
                    // Linux keeps the copied target locked but always clears
                    // VM_LOCKED and VM_LOCKONFAULT on the source VMA after a
                    // successful MREMAP_DONTUNMAP move.
                    VmaLockMode::Unlocked,
                    advice_policy,
                    replacement.clone(),
                )
                .ok_or(StarryError::BadState)?;
            final_successor = final_successor
                .with_mapping_entry(replacement_entry, false)
                .ok_or(StarryError::BadState)?;
        } else {
            if let Some(tail) = tail_range {
                final_successor = final_successor
                    .without_range(tail)
                    .ok_or(StarryError::BadState)?;
            }
            final_successor = final_successor
                .without_range(moved_source_range)
                .ok_or(StarryError::BadState)?;
        }
        self.validate_memlock_successor(&final_successor, memlock_limit)?;
        let before_vmas = self.vma_root.len();
        let graph_preimage = self.capture_mapping_graph_snapshot(&rollback_ranges)?;

        let mut mutation = self.prepare_mutation_range(src, src_size);
        mutation
            .try_reserve_tlb_ranges(5)
            .map_err(|error| match error {
                MutationError::ResourceExhausted => StarryError::NoMemory,
                _ => StarryError::BadState,
            })?;
        mutation
            .add_tlb_range(TlbRange::new(target, target_size).ok_or(StarryError::InvalidInput)?);
        let retire_epoch = mutation
            .receipt()
            .base_epoch
            .checked_next()
            .ok_or(StarryError::BadState)?;

        // Linux moves a complete PMD leaf directly, but splits a PMD when
        // either the moved source extent or the replacement target cuts only
        // part of it.  Consume every deposited table before capturing the
        // rollback preimage, and bind the full PMD invalidations to this same
        // mremap receipt.
        let split_ranges = [moved_source_range, target_range];
        let splits = self.apply_partial_huge_splits_for_ranges(&split_ranges)?;
        for index in 0..splits.len() {
            let split = &splits[index];
            let Some(tlb_range) =
                TlbRange::new(split.installed.block_vaddr(), split.installed.block_size())
            else {
                return self.abort_unpublished_huge_splits(splits, StarryError::BadState);
            };
            mutation.add_tlb_range(tlb_range);
        }

        let preimage = match self.capture_mapping_preimage_ranges(&rollback_ranges) {
            Ok(preimage) => preimage,
            Err(error) => return self.abort_unpublished_huge_splits(splits, error),
        };
        let mut target_owners = match replace_target
            .then(|| self.prepare_retired_mapping_owners(target_range))
            .transpose()
        {
            Ok(owners) => owners,
            Err(error) => {
                return self.abort_unpublished_split_mapping_mutation_ranges(
                    &rollback_ranges,
                    preimage,
                    None,
                    splits,
                    error,
                );
            }
        };
        let mut tail_owners = match tail_range
            .map(|range| self.prepare_retired_mapping_owners(range))
            .transpose()
        {
            Ok(owners) => owners,
            Err(error) => {
                return self.abort_unpublished_split_mapping_mutation_ranges(
                    &rollback_ranges,
                    preimage,
                    None,
                    splits,
                    error,
                );
            }
        };
        let mut page_table_reclaims = if replace_target || tail_range.is_some() {
            match self.prepare_page_table_reclaims(&rollback_ranges) {
                Ok(reclaims) => reclaims,
                Err(error) => {
                    return self.abort_unpublished_split_mapping_mutation_ranges(
                        &rollback_ranges,
                        preimage,
                        None,
                        splits,
                        error,
                    );
                }
            }
        } else {
            MappingMutationContext::for_published_mutation(0)?
        };

        let mut memfd_deltas = crate::syscall::memfd_prepare_aspace_replace_deltas(
            self,
            target,
            target_size,
            permissions.current,
            &target_backend,
        );
        if dontunmap {
            if let Some(replacement) = source_replacement.as_ref() {
                memfd_deltas.extend(crate::syscall::memfd_prepare_aspace_replace_deltas(
                    self,
                    src,
                    move_size,
                    permissions.current,
                    replacement,
                ));
            }
        } else {
            memfd_deltas.extend(crate::syscall::memfd_prepare_aspace_unmap_deltas(
                self, src, src_size,
            ));
        }

        let apply_result = (|| -> StarryResult<usize> {
            let target_materialization = self.apply_mapping_pages_unpublished(
                target_range,
                permissions,
                &target_backend,
                replace_target,
                &mut page_table_reclaims,
            )?;
            self.vma_root = Arc::new(target_successor.clone());

            // Move nonresident owners with the same transaction as PTEs.
            // The captured preimage restores both ranges on any failure.
            let mut moved_swap = Vec::new();
            for (&address, page) in self.swapped_pages.range(src..src + move_size) {
                moved_swap
                    .try_reserve(1)
                    .map_err(|_| StarryError::NoMemory)?;
                moved_swap.push((target + (address - src), page.clone()));
            }
            self.forget_swap_range(moved_source_range);
            self.swapped_pages.extend(moved_swap);
            let moved_pages = self.apply_move_pages(src, target, move_size)?;
            let prepared_moved_slots =
                self.prepare_moved_slots(&moved_pages, target_backend.mapping_id())?;
            if !dontunmap && let Some(tail) = tail_range {
                self.apply_unmap_pages_unpublished(tail, &mut page_table_reclaims)?;
            }

            if replace_target {
                self.detach_mapping_slots(target_range)?;
            }
            self.publish_prepared_pte_owners(
                &target_backend,
                target_range,
                &target_materialization,
            )?;
            self.publish_moved_slots(prepared_moved_slots)?;
            if !dontunmap && let Some(tail) = tail_range {
                self.detach_mapping_slots(tail)?;
            }
            if self
                .mapping_slots_overlapping(moved_source_range)
                .next()
                .is_some()
            {
                return Err(StarryError::BadState);
            }
            self.vma_root = Arc::new(final_successor.clone());

            self.vm_stat.on_map((target_size / PAGE_SIZE_4K) as u64);
            if target_removed_pages != 0 {
                self.vm_stat.on_unmap(target_removed_pages);
            }
            if !dontunmap {
                self.vm_stat.on_unmap((src_size / PAGE_SIZE_4K) as u64);
            }
            Ok(moved_pages.len())
        })();

        let moved_leaves = match apply_result {
            Ok(moved) => moved,
            Err(error) => {
                let parked = target_owners.is_some()
                    || tail_owners.is_some()
                    || page_table_reclaims.pte_changed();
                if let Some(owners) = target_owners.take() {
                    self.park_retired_mapping_owners(retire_epoch, owners);
                }
                if let Some(owners) = tail_owners.take() {
                    self.park_retired_mapping_owners(retire_epoch, owners);
                }
                self.park_page_table_reclaims(retire_epoch, page_table_reclaims);
                return self.abort_unpublished_split_mapping_mutation_ranges(
                    &rollback_ranges,
                    preimage,
                    parked.then_some(retire_epoch),
                    splits,
                    error,
                );
            }
        };
        if let Some(owners) = target_owners.take() {
            self.park_retired_mapping_owners(retire_epoch, owners);
        }
        if let Some(owners) = tail_owners.take() {
            self.park_retired_mapping_owners(retire_epoch, owners);
        }
        self.park_page_table_reclaims(retire_epoch, page_table_reclaims);

        let after_vmas = self.vma_root.len();
        mutation.set_vma_delta(VmaDelta {
            inserted: u32::try_from(after_vmas.saturating_sub(before_vmas)).unwrap_or(u32::MAX),
            removed: u32::try_from(before_vmas.saturating_sub(after_vmas)).unwrap_or(u32::MAX),
            ..VmaDelta::default()
        });
        mutation.set_pte_delta(PteDelta {
            mapped: u32::try_from(moved_leaves).unwrap_or(u32::MAX),
            unmapped: u32::try_from(moved_leaves).unwrap_or(u32::MAX),
            ..PteDelta::default()
        });
        if let Err(error) =
            self.set_mapping_graph_receipt_delta(&mut mutation, &graph_preimage, &rollback_ranges)
        {
            return self.abort_unpublished_split_mapping_mutation_ranges(
                &rollback_ranges,
                preimage,
                Some(retire_epoch),
                splits,
                error,
            );
        }

        match self.commit_mutation_classified(mutation) {
            Ok(()) => {
                self.release_retired_mapping_owners(retire_epoch);
                crate::syscall::memfd_apply_shared_writable_deltas(&memfd_deltas);
                Ok(())
            }
            Err(CommitMutationError::PublishedPendingTlb(error)) => {
                crate::syscall::memfd_apply_shared_writable_deltas(&memfd_deltas);
                Err(error)
            }
            Err(CommitMutationError::Unpublished(error)) => self
                .abort_unpublished_split_mapping_mutation_ranges(
                    &rollback_ranges,
                    preimage,
                    Some(retire_epoch),
                    splits,
                    error,
                ),
        }
    }

    fn heap_extension_address(&self, start: VirtAddr, flags: MappingFlags) -> Option<VirtAddr> {
        let address = start.checked_sub(1)?;
        let entry = self.vma_root.lookup_entry(address)?;
        let snapshot = entry.snapshot();
        (entry.end() == start
            && entry.start().as_usize() >= self.heap.start
            && entry.operation().is_base_anonymous_named("[heap]")
            && snapshot.rights == flags
            && snapshot.reported_rights == flags
            && snapshot.max_rights == flags
            && snapshot.huge_page_advice == HugePageAdvice::Default
            && snapshot.lock_mode == VmaLockMode::Unlocked
            && snapshot.advice_policy == VmaAdvicePolicy::DEFAULT)
            .then_some(address)
    }

    /// Appends a fresh, lazy private-anonymous mmap to a compatible left VMA.
    /// The caller retains the MM lock and uses the normal map transaction when
    /// this returns false. Existing mapping identities and resident owners are
    /// preserved; this never combines two independently materialized sources.
    pub(crate) fn try_append_anonymous_mapping(
        &mut self,
        start: VirtAddr,
        size: usize,
        permissions: MappingPermissions,
    ) -> StarryResult<bool> {
        self.validate_region(start, size)?;
        let Some(previous_address) = start.checked_sub(1) else {
            return Ok(false);
        };
        let Some(previous) = self.vma_root.lookup_entry(previous_address) else {
            return Ok(false);
        };
        let snapshot = previous.snapshot();
        if previous.end() != start
            || !previous.operation().is_base_anonymous_named("")
            || snapshot.rights != permissions.current
            || snapshot.reported_rights != permissions.reported
            || snapshot.max_rights != permissions.maximum
            || snapshot.huge_page_advice != HugePageAdvice::Default
            || snapshot.lock_mode != VmaLockMode::Unlocked
            || snapshot.advice_policy != VmaAdvicePolicy::DEFAULT
        {
            return Ok(false);
        }
        // extend_area owns the immutable-root preimage, overlap check,
        // accounting, publication receipt and rollback for the new suffix.
        // Anonymous map_range is lazy, so no PTE outside that suffix changes.
        self.extend_area(previous_address, size)?;
        Ok(true)
    }

    /// Grows the mapping containing `addr` by `additional_size` at its end.
    pub fn extend_area(&mut self, addr: VirtAddr, additional_size: usize) -> StarryResult {
        self.extend_area_with_memlock(addr, additional_size, None)
    }

    pub(crate) fn extend_area_with_memlock(
        &mut self,
        addr: VirtAddr,
        additional_size: usize,
        memlock_limit: Option<MemlockLimit>,
    ) -> StarryResult {
        self.extend_area_classified(addr, additional_size, memlock_limit)?
            .into_result()
    }

    fn extend_area_classified(
        &mut self,
        addr: VirtAddr,
        additional_size: usize,
        memlock_limit: Option<MemlockLimit>,
    ) -> StarryResult<AddressSpaceMutationOutcome> {
        if additional_size == 0 {
            return Ok(AddressSpaceMutationOutcome::Complete);
        }
        let entry = self
            .vma_root
            .lookup_entry(addr)
            .ok_or(StarryError::InvalidInput)?;
        if !additional_size.is_multiple_of(PAGE_SIZE_4K) {
            return Err(StarryError::InvalidInput);
        }
        let old_end = entry.end();
        let grown = VirtAddrRange::try_from_start_size(old_end, additional_size)
            .ok_or(StarryError::InvalidInput)?;
        let preimage = self.capture_mapping_preimage(grown)?;
        let graph_preimage = self.capture_mapping_graph_snapshot(&[grown])?;
        let mut mutation = self.prepare_mutation_range(old_end, additional_size);
        if entry
            .end()
            .checked_add(additional_size)
            .is_none_or(|new_end| new_end > self.end())
        {
            return Err(StarryError::NoMemory);
        }
        let (materialized_range, operation, materialization) =
            match self.apply_extend_unpublished(addr, additional_size, memlock_limit) {
                Ok(applied) => applied,
                Err(error) => {
                    return self
                        .abort_unpublished_mapping_mutation(grown, preimage, error)
                        .map(|()| AddressSpaceMutationOutcome::Complete);
                }
            };
        if materialized_range != grown {
            return self
                .abort_unpublished_mapping_mutation(grown, preimage, StarryError::BadState)
                .map(|()| AddressSpaceMutationOutcome::Complete);
        }
        self.vm_stat.on_map((additional_size / PAGE_SIZE_4K) as u64);
        if let Err(error) = self.publish_prepared_pte_owners(&operation, grown, &materialization) {
            return self
                .abort_unpublished_mapping_mutation(grown, preimage, error)
                .map(|()| AddressSpaceMutationOutcome::Complete);
        }
        if let Err(error) =
            self.set_mapping_graph_receipt_delta(&mut mutation, &graph_preimage, &[grown])
        {
            return self
                .abort_unpublished_mapping_mutation(grown, preimage, error)
                .map(|()| AddressSpaceMutationOutcome::Complete);
        }
        match self.commit_mutation_classified(mutation) {
            Ok(()) => Ok(AddressSpaceMutationOutcome::Complete),
            Err(CommitMutationError::PublishedPendingTlb(error)) => {
                Ok(AddressSpaceMutationOutcome::PublishedPendingTlb(error))
            }
            Err(CommitMutationError::Unpublished(error)) => self
                .abort_unpublished_mapping_mutation(grown, preimage, error)
                .map(|()| AddressSpaceMutationOutcome::Complete),
        }
    }

    /// To process data in this area with the given function.
    ///
    /// Now it supports reading and writing data in the given interval.
    fn process_area_data<F>(&self, start: VirtAddr, size: usize, mut f: F) -> StarryResult
    where
        F: FnMut(VirtAddr, usize, usize),
    {
        if size == 0 {
            return Ok(());
        }
        if !self.contains_range(start, size) {
            return Err(StarryError::InvalidInput);
        }
        let end = start.checked_add(size).ok_or(StarryError::InvalidInput)?;
        // Aligning with the low-level helper can wrap at `usize::MAX`; use a
        // checked addition so user-copy never turns an invalid end into a
        // low address.
        let end_align_up = end
            .as_usize()
            .checked_add(PAGE_SIZE_4K - 1)
            .map(|value| VirtAddr::from_usize(value & !(PAGE_SIZE_4K - 1)))
            .ok_or(StarryError::InvalidInput)?;
        let page_start = start.align_down_4k();
        let pages = PageIter4K::new(page_start, end_align_up).ok_or(StarryError::InvalidInput)?;
        let mut copied = 0usize;
        for vaddr in pages {
            let (paddr, ..) = self.pt.query(vaddr).map_err(|_| StarryError::BadAddress)?;
            let page_offset = if vaddr == page_start {
                start.align_offset_4k()
            } else {
                0
            };
            let copy_size = (PAGE_SIZE_4K - page_offset).min(size - copied);
            if copy_size == 0 {
                break;
            }
            let paddr = paddr
                .checked_add(page_offset)
                .ok_or(StarryError::BadAddress)?;
            f(phys_to_virt(paddr), copied, copy_size);
            copied = copied
                .checked_add(copy_size)
                .ok_or(StarryError::InvalidInput)?;
        }
        (copied == size)
            .then_some(())
            .ok_or(StarryError::BadAddress)
    }

    pub fn read(&self, start: VirtAddr, buf: &mut [u8]) -> StarryResult {
        self.process_area_data(start, buf.len(), |src, offset, read_size| unsafe {
            core::ptr::copy_nonoverlapping(src.as_ptr(), buf.as_mut_ptr().add(offset), read_size);
        })
    }

    /// Copies kernel bytes into already resident mappings.
    ///
    /// The caller owns access policy, including forced debugger/loader writes.
    /// Exclusive address-space access covers COW preparation and copying: an
    /// earlier population is not a lease against a subsequent fork. Missing
    /// pages remain errors rather than implicit faults.
    pub fn write(&mut self, start: VirtAddr, buf: &[u8]) -> StarryResult {
        if buf.is_empty() {
            return Ok(());
        }
        if !self.contains_range(start, buf.len()) {
            return Err(StarryError::InvalidInput);
        }
        let mut written = 0;
        while written < buf.len() {
            let address = start
                .checked_add(written)
                .ok_or(StarryError::InvalidInput)?;
            let (_, flags, leaf_size) = self
                .pt
                .query(address)
                .map_err(|_| StarryError::BadAddress)?;
            let entry = self
                .vma_root
                .lookup_entry(address)
                .ok_or(StarryError::BadAddress)?;
            if entry.operation_clone().requires_fork_write_protect()
                && !flags.contains(MappingFlags::WRITE)
            {
                self.populate_area_for_access(
                    address.align_down(leaf_size),
                    leaf_size,
                    MappingFlags::WRITE,
                    Some(leaf_size),
                )?;
            }
            let (physical, ..) = self
                .pt
                .query(address)
                .map_err(|_| StarryError::BadAddress)?;
            let len = (buf.len() - written).min(PAGE_SIZE_4K - address.align_offset_4k());
            // SAFETY: the exclusive MM borrow retains this resident span and
            // completes private COW replacement before the bounded write.
            // Callers provide a non-aliasing kernel source slice.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    buf.as_ptr().add(written),
                    phys_to_virt(physical).as_mut_ptr(),
                    len,
                );
            }
            written += len;
        }
        Ok(())
    }

    /// Synchronizes instruction fetch after modifying executable memory through this address space.
    pub fn sync_modified_text(&self, start: VirtAddr, size: usize) -> StarryResult {
        if size == 0 {
            return Ok(());
        }

        self.process_area_data(start, size, |dst, _offset, sync_size| {
            let range = ax_cpu::cache::CacheRange::new(dst, sync_size)
                .expect("mapped text chunk must not wrap");
            // SAFETY: process_area_data retains the translated backing mapping
            // for this chunk until the callback completes its cache maintenance.
            unsafe { ax_cpu::cache::clean_dcache_range_to_pou(range) };
        })?;
        ax_cpu::cache::flush_icache_all();
        Ok(())
    }

    /// Updates mapping within the specified virtual address range.
    ///
    /// Returns an error if the address range is out of the address space or not
    /// aligned.
    pub fn protect(&mut self, start: VirtAddr, size: usize, flags: MappingFlags) -> StarryResult {
        self.protect_with_reported_flags(start, size, flags, flags)
    }

    pub fn protect_with_reported_flags(
        &mut self,
        start: VirtAddr,
        size: usize,
        flags: MappingFlags,
        reported_flags: MappingFlags,
    ) -> StarryResult {
        self.validate_region(start, size)?;
        let range = VirtAddrRange::from_start_size(start, size);

        // Validate against the immutable permission envelope before touching
        // any PTE or VMA fragment.  This is intentionally done here (rather
        // than in one backend) because a range can span several fragments and
        // the envelope belongs to the VMA record itself.
        start.checked_add(size).ok_or(StarryError::InvalidInput)?;
        // The bounds check reads only the VMAs the range covers. Walking the
        // whole map and breaking out of it saved nothing: `iter_entries` builds
        // the entire vector before the loop gets to look at the first entry.
        let mut denied = false;
        let mut unchanged = cfg!(feature = "venuos-mprotect-unchanged") && !range.is_empty();
        let mut covered = range.start;
        self.vma_root.for_each_overlapping_entry(range, |entry| {
            let snapshot = entry.snapshot();
            unchanged &= entry.start() <= covered
                && snapshot.rights == flags
                && snapshot.reported_rights == reported_flags;
            covered = entry.end().min(range.end);
            if entry.max_rights().contains(flags) {
                return true;
            }
            denied = true;
            false
        });
        if denied {
            return Err(StarryError::PermissionDenied);
        }
        if unchanged
            && covered == range.end
            && !self.mutation_gate.needs_repair()
            && self.mutation_gate.pending_count() == 0
        {
            // Matching VMA rights do not imply writable COW PTEs. Preserve
            // those PTEs, and never bypass repair or old TLB obligations.
            return Ok(());
        }

        let optional_prefault = cfg!(feature = "venuos-mprotect-prefault")
            && self.can_prefault_protection(range, flags, reported_flags);
        let vma_preimage = self.vma_root.clone();
        let vm_stat_preimage = self.vm_stat.snapshot();
        let before_vmas = self.vma_root.len();
        let mut mutation = self.prepare_mutation_range(start, size);
        mutation
            .try_reserve_tlb_ranges(2)
            .map_err(|_| StarryError::NoMemory)?;
        let splits = self.apply_partial_huge_splits(range)?;
        for split in &splits {
            let Some(tlb_range) =
                TlbRange::new(split.installed.block_vaddr(), split.installed.block_size())
            else {
                return self.abort_unpublished_protection(
                    vma_preimage,
                    vm_stat_preimage,
                    &[],
                    splits,
                    StarryError::BadState,
                );
            };
            mutation.add_tlb_range(tlb_range);
        }
        let protection_preimage = match self.capture_protection_leaf_preimage(range) {
            Ok(preimage) => preimage,
            Err(error) => {
                return self.abort_unpublished_protection(
                    vma_preimage,
                    vm_stat_preimage,
                    &[],
                    splits,
                    error,
                );
            }
        };
        let optional_prefault = optional_prefault && protection_preimage.is_empty();
        let fresh_anonymous =
            cfg!(feature = "venuos-mprotect-fresh-pte") && optional_prefault && splits.is_empty();
        if fresh_anonymous {
            // There is no old translation or owner to invalidate. Reuse the
            // same guarded publication as mmap and a first PTE install; local
            // map_page invalidation and the loaded-MM footprint are unchanged.
            mutation = self.prepare_fresh_pte_mutation_range(start, size);
            if let Err(error) = self.mutation_gate.validate_publish_preconditions(&mutation) {
                return self.abort_unpublished_protection(
                    vma_preimage,
                    vm_stat_preimage,
                    &protection_preimage,
                    splits,
                    Self::map_unpublished_mutation_error(error),
                );
            }
        }
        // A fresh population acquires frame owners, so the protection-only
        // leaf preimage is insufficient if the final receipt is rejected.
        let population_preimage =
            if optional_prefault && cfg!(feature = "venuos-mprotect-prefault-batch") {
                match self.capture_mapping_preimage(range) {
                    Ok(preimage) => Some(preimage),
                    Err(StarryError::NoMemory) if !self.mutation_gate.needs_repair() => None,
                    Err(error) => {
                        return self.abort_unpublished_protection(
                            vma_preimage,
                            vm_stat_preimage,
                            &protection_preimage,
                            splits,
                            error,
                        );
                    }
                }
            } else {
                None
            };
        let batch_prefault = population_preimage.is_some();
        let protected_leaves = protection_preimage.len();
        mutation.set_pte_delta(PteDelta {
            protected: u32::try_from(protected_leaves).unwrap_or(u32::MAX),
            ..PteDelta::default()
        });
        let split_slots = splits
            .iter()
            .map(|split| split.child_slots.len().saturating_sub(1))
            .sum::<usize>();
        mutation.set_mapping_delta(MappingDelta {
            attached: u32::try_from(split_slots).unwrap_or(u32::MAX),
            ..MappingDelta::default()
        });
        let touched_memfds =
            crate::syscall::memfd_collect_metas_touching_mprotect_range(self, start, size);
        if flags.contains(MappingFlags::EXECUTE) {
            for leaf in &protection_preimage {
                let key = MappingSlotKey {
                    space_id: self.id,
                    va: leaf.va,
                };
                let slot = self
                    .mapping_slots
                    .get(&key)
                    .expect("published executable leaf must retain its mapping owner");
                slot.page.prepare_executable_mapping(
                    leaf.paddr,
                    leaf.page_size,
                    flags | (leaf.flags & (MappingFlags::DEVICE | MappingFlags::UNCACHED)),
                );
            }
        }
        let protection = if fresh_anonymous {
            self.apply_fresh_anonymous_protection_unpublished(range, flags, reported_flags)
        } else {
            self.apply_protection_unpublished(range, flags, reported_flags)
        };
        if let Err(error) = protection {
            return self.abort_unpublished_protection(
                vma_preimage,
                vm_stat_preimage,
                &protection_preimage,
                splits,
                error,
            );
        }
        if cfg!(feature = "venuos-mprotect-exclusive")
            && !protection_preimage.is_empty()
            && flags.contains(MappingFlags::WRITE)
            && !self.mutation_gate.needs_repair()
            && self.mutation_gate.pending_count() == 0
            && let Err(error) = self.grant_exclusive_anonymous_write(&protection_preimage, flags)
        {
            return self.abort_unpublished_protection(
                vma_preimage,
                vm_stat_preimage,
                &protection_preimage,
                splits,
                error,
            );
        }
        if batch_prefault
            && let Err(error) = self.apply_optional_protection_population(range, &mut mutation)
        {
            return self.abort_unpublished_mapping_mutation(
                range,
                population_preimage.expect("batch population retained its complete preimage"),
                error,
            );
        }
        let after_vmas = self.vma_root.len();
        mutation.set_vma_delta(VmaDelta {
            split: u32::try_from(after_vmas.saturating_sub(before_vmas)).unwrap_or(u32::MAX),
            merged: u32::try_from(before_vmas.saturating_sub(after_vmas)).unwrap_or(u32::MAX),
            ..VmaDelta::default()
        });

        match self.commit_mutation_classified(mutation) {
            Ok(()) => {
                crate::syscall::memfd_resync_shared_writable_counts_after_mprotect(
                    self,
                    &touched_memfds,
                );
                if optional_prefault && !batch_prefault {
                    self.populate_protection_optionally(range)
                } else {
                    Ok(())
                }
            }
            Err(CommitMutationError::PublishedPendingTlb(error)) => {
                // Publication is already externally visible; side-band
                // accounting follows it even while old frame ownership stays
                // quarantined behind the outstanding TLB receipt.
                crate::syscall::memfd_resync_shared_writable_counts_after_mprotect(
                    self,
                    &touched_memfds,
                );
                Err(error)
            }
            Err(CommitMutationError::Unpublished(error)) => {
                if let Some(preimage) = population_preimage {
                    // Eligibility proved that the range had no slots or
                    // occupied leaves, hence no partial huge split to undo.
                    self.abort_unpublished_mapping_mutation(range, preimage, error)
                } else {
                    self.abort_unpublished_protection(
                        vma_preimage,
                        vm_stat_preimage,
                        &protection_preimage,
                        splits,
                        error,
                    )
                }
            }
        }
    }

    /// Populates a fresh range inside its protection receipt. A complete
    /// local rollback retains the new VMA permissions when optional frame
    /// preparation runs out of memory; failure of the final mandatory receipt
    /// is still propagated by the caller using the original full preimage.
    fn apply_optional_protection_population(
        &mut self,
        range: VirtAddrRange,
        mutation: &mut PreparedMutation,
    ) -> StarryResult {
        let snapshots = (|| {
            let preimage = self.capture_mapping_preimage(range)?;
            let graph = self.capture_mapping_graph_snapshot(&[range])?;
            Ok((preimage, graph))
        })();
        let (preimage, graph) = match snapshots {
            Ok(snapshots) => snapshots,
            Err(StarryError::NoMemory) if !self.mutation_gate.needs_repair() => return Ok(()),
            Err(error) => return Err(error),
        };
        let populated = (|| {
            let populated =
                self.apply_populate_area(range.start, range.size(), MappingFlags::WRITE, None)?;
            self.set_mapping_graph_receipt_delta(mutation, &graph, &[range])?;
            Ok(populated)
        })();
        match populated {
            Ok(populated) => {
                mutation.set_pte_delta(PteDelta {
                    mapped: u32::try_from(populated).unwrap_or(u32::MAX),
                    ..PteDelta::default()
                });
                Ok(())
            }
            Err(error) => match self.abort_unpublished_mapping_mutation(range, preimage, error) {
                Err(StarryError::NoMemory) if !self.mutation_gate.needs_repair() => Ok(()),
                result => result,
            },
        }
    }

    /// Limits optional residency to a fresh, ordinary private anonymous VMA.
    fn can_prefault_protection(
        &self,
        range: VirtAddrRange,
        flags: MappingFlags,
        reported_flags: MappingFlags,
    ) -> bool {
        let access = MappingFlags::READ | MappingFlags::WRITE | MappingFlags::EXECUTE;
        if range.is_empty()
            || range.size() > 1024 * 1024
            || flags & access != (MappingFlags::READ | MappingFlags::WRITE)
            || reported_flags & access != (MappingFlags::READ | MappingFlags::WRITE)
            || self.mutation_gate.needs_repair()
            || self.mapping_slots_overlapping(range).next().is_some()
            || self
                .swapped_pages
                .range(range.start..range.end)
                .next()
                .is_some()
        {
            return false;
        }
        let Some(entry) = self.vma_root.lookup_entry_ref(range.start) else {
            return false;
        };
        let snapshot = entry.snapshot();
        entry.end() >= range.end
            && snapshot.rights & access == MappingFlags::empty()
            && snapshot.reported_rights & access == MappingFlags::empty()
            && entry.operation().is_base_anonymous_named("")
            && snapshot.huge_page_advice == HugePageAdvice::Default
            && snapshot.lock_mode == VmaLockMode::Unlocked
            && snapshot.advice_policy == VmaAdvicePolicy::DEFAULT
            && self.mutation_gate.pending_count() == 0
    }

    /// Only an unpublished, completely rolled-back allocation failure may
    /// retain the already committed lazy protection change as success.
    fn populate_protection_optionally(&mut self, range: VirtAddrRange) -> StarryResult {
        match self.populate_area_for_access_classified(
            range.start,
            range.size(),
            MappingFlags::WRITE,
            None,
        ) {
            Err(StarryError::NoMemory) if !self.mutation_gate.needs_repair() => Ok(()),
            result => result?.into_result(),
        }
    }

    /// Reuses the write-fault ownership proof while retaining this MM's lock.
    fn grant_exclusive_anonymous_write(
        &mut self,
        leaves: &[ProtectionLeafPreimage],
        flags: MappingFlags,
    ) -> StarryResult {
        for leaf in leaves {
            // Preserve write-fault handling for PROT_NONE and non-readable leaves.
            if !leaf.flags.contains(MappingFlags::READ) {
                continue;
            }
            let entry = self
                .vma_root
                .lookup_entry_ref(leaf.va)
                .ok_or(StarryError::BadState)?;
            if !entry.operation().is_private_anonymous() {
                continue;
            }
            let key = MappingSlotKey {
                space_id: self.id,
                va: leaf.va,
            };
            let slot = self.mapping_slots.get(&key).ok_or(StarryError::BadState)?;
            if slot.mm_id != self.id
                || slot.va != leaf.va
                || slot.mapping != entry.operation().mapping_id()
                || slot.state() != SlotState::Present
                || slot.mapped_paddr() != Some(leaf.paddr)
                || PAGE_SIZE_4K.checked_shl(slot.page_order.get().into()) != Some(leaf.page_size)
            {
                return Err(StarryError::BadState);
            }
            if slot.resident_kind() != Some(RssKind::Anon)
                || !entry
                    .operation()
                    .can_restore_anonymous_write(&slot.page, self.id)
            {
                continue;
            }
            let (paddr, current_flags, size) = self.pt.query(leaf.va)?;
            if paddr != leaf.paddr || size != leaf.page_size {
                return Err(StarryError::BadState);
            }
            if !current_flags.contains(MappingFlags::WRITE)
                && self.pt.protect_page(leaf.va, flags)? != leaf.page_size
            {
                return Err(StarryError::BadState);
            }
        }
        Ok(())
    }

    fn ensure_quiescent_for_content_clear(&self) -> StarryResult {
        if self.tlb_targets.load(core::sync::atomic::Ordering::Acquire) != 0
            || self.mutation_gate.pending_count() != 0
            || self.pending_retired_mapping_batches() != 0
        {
            return Err(StarryError::ResourceBusy);
        }
        Ok(())
    }

    /// Releases user mappings after the caller has proved that this page table
    /// cannot be installed on a CPU. Unpublished images keep their root for
    /// reuse; retired MMs detach the entire root after lifecycle quiescence.
    /// This step does not publish an epoch or side-band event by itself.
    fn clear_quiescent_contents(&mut self, retired: bool) -> StarryResult {
        self.ensure_quiescent_for_content_clear()?;
        if retired {
            // No CPU or walker can reach this retired root, and MappingSlot
            // owns each data frame independently of its PTE. Unlike Linux's
            // unmap_vmas/free_pgtables sequence, this teardown can release
            // the root and all owners without per-VMA or per-leaf unmapping.
            // SAFETY: RetirePermit has quiesced all users, and the check above
            // excludes active CPUs, pending TLB receipts and retained owners.
            unsafe { self.pt.detach(|token| token.reclaim()) };
        } else {
            let range = self.layout.range();
            let operations = self.mapping_operation_fragments(range, false)?;
            if operations
                .iter()
                .any(|(fragment, operation)| !operation.validate_unmap_range(*fragment, &self.pt))
            {
                return Err(StarryError::BadState);
            }
            let leaf_count = self.occupied_pte_leaves_overlapping(&[range])?.len();
            let mut page_table_reclaims =
                MappingMutationContext::for_published_mutation(leaf_count)?;
            // An unpublished loader image is held by one `&mut AddrSpace`.
            // Keep its root reusable and reclaim detached intermediate tables
            // only after every backend has finished changing its PTEs.
            let clear_result = operations
                .into_iter()
                .try_for_each(|(fragment, operation)| {
                    operation.unmap_range(fragment, &mut page_table_reclaims, &mut self.pt)
                });
            // SAFETY: the quiescence check above excludes page-table users
            // and pending TLB receipts for this unpublished image.
            unsafe { page_table_reclaims.reclaim() };
            if let Err(error) = clear_result {
                self.mutation_gate.mark_needs_repair();
                return Err(error);
            }
        }
        let slots = core::mem::take(&mut self.mapping_slots);
        self.has_huge_mapping_slots = false;
        for slot in slots.into_values() {
            // SAFETY: the retired root has no hardware users, or this loader
            // image was never installed; the check above excludes pending
            // shootdowns and retained page-table owners.
            unsafe { slot.confirm_quiescent_huge_split_deposit() };
            slot.detach();
        }
        self.swapped_pages.clear();
        self.resident_watermark.reset();
        self.vm_stat.on_clear();
        self.vma_root = Arc::new(VmaMap::default());
        self.executable_file = None;
        // Once every materialized and software owner is empty, a prior repair
        // bit belonging solely to this unpublished/retired image is resolved.
        self.mutation_gate.clear_repair();
        Ok(())
    }

    /// Aborts an address-space image that has never been registered in
    /// [`MmHandle`] or installed by the scheduler.
    ///
    /// Linux drops `bprm->mm` through `mmput()` before `begin_new_exec`; it does
    /// not publish an externally visible VMA mutation for a failed ELF or
    /// interpreter attempt.  Starry keeps the allocated root so the loader may
    /// reuse its borrowed kernel entries, but the discard has the same
    /// unpublished semantics: no [`MutationReceipt`] and no epoch advance.
    pub(crate) fn reset_uninstalled_for_loader(&mut self) -> StarryResult {
        self.ensure_quiescent_for_content_clear()?;
        let range = self.layout.range();
        let memfd_deltas =
            crate::syscall::memfd_prepare_aspace_unmap_deltas(self, range.start, range.size());
        self.clear_quiescent_contents(false)?;
        self.resident_pages = ResidentPageCounts::default();
        self.heap = HeapState::new(USER_HEAP_BASE);
        self.executable_data = ExecutableDataLayout::default();
        crate::syscall::memfd_apply_shared_writable_deltas(&memfd_deltas);
        Ok(())
    }

    /// Clears a retired, formerly published MM and records that teardown in
    /// the ordinary mutation protocol after quiescent whole-tree detach.
    fn clear_retired_contents(&mut self) -> StarryResult {
        self.ensure_quiescent_for_content_clear()?;
        let base_epoch = self.vm_epoch();
        base_epoch.checked_next().ok_or(StarryError::BadState)?;
        let range = self.layout.range();
        let removed_vmas = self.vma_root.len();
        let detached_slots = self.mapping_slots.len();
        let materialized_pages = self
            .mapping_slots
            .values()
            .try_fold(0usize, |pages, slot| {
                pages.checked_add(1usize.checked_shl(slot.page_order.get().into())?)
            })
            .ok_or(StarryError::BadState)?;
        let memfd_deltas =
            crate::syscall::memfd_prepare_aspace_unmap_deltas(self, range.start, range.size());
        let mut mutation = self.prepare_mutation_range(range.start, range.size());
        mutation.set_vma_delta(VmaDelta {
            removed: u32::try_from(removed_vmas).unwrap_or(u32::MAX),
            ..VmaDelta::default()
        });
        mutation.set_pte_delta(PteDelta {
            unmapped: u32::try_from(materialized_pages).unwrap_or(u32::MAX),
            ..PteDelta::default()
        });
        mutation.set_mapping_delta(MappingDelta {
            detached: u32::try_from(detached_slots).unwrap_or(u32::MAX),
            ..MappingDelta::default()
        });
        mutation.set_resident_delta(self.resident_pages.checked_negated_delta()?);
        self.clear_quiescent_contents(true)?;
        let result = self.commit_mutation(mutation);
        if self.vm_epoch() != base_epoch {
            crate::syscall::memfd_apply_shared_writable_deltas(&memfd_deltas);
        }
        result
    }

    /// Reclaims all mappings after lifecycle quiescence.
    pub(crate) fn try_reclaim_contents(&mut self) -> StarryResult {
        // A retired permit is only valid after every CPU has switched away
        // and every earlier shootdown receipt has been acknowledged.  Keep
        // this check in the owning address-space object as a second line of
        // defence: callers must not be able to clear a root merely because an
        // `Arc` happened to be the last strong reference.
        if self.tlb_targets.load(core::sync::atomic::Ordering::Acquire) != 0
            || self.mutation_gate.pending_count() != 0
            || self.pending_retired_mapping_batches() != 0
        {
            return Err(StarryError::ResourceBusy);
        }
        self.clear_retired_contents()?;
        Ok(())
    }

    /// Checks whether an access to the specified memory region is valid.
    ///
    /// Returns `true` if the memory region given by `range` is all mapped and
    /// has proper permission flags (i.e. containing `access_flags`).
    pub fn can_access_range(
        &self,
        start: VirtAddr,
        size: usize,
        access_flags: MappingFlags,
    ) -> bool {
        let Some(range) = VirtAddrRange::try_from_start_size(start, size) else {
            return false;
        };
        if range.is_empty() {
            return false;
        }
        // This sits under every user-pointer check, so it must not allocate or
        // touch a reference count per VMA: an ordinary `clock_gettime` writing
        // one `timespec` was flattening the whole VMA tree.
        let mut cursor = range.start;
        let mut permitted = false;
        self.vma_root.for_each_overlapping(range, |vma| {
            if vma.range.end <= cursor {
                return true;
            }
            if vma.range.start > cursor || !vma.rights.contains(access_flags) {
                return false;
            }
            cursor = vma.range.end.min(range.end);
            if cursor >= range.end {
                permitted = true;
                return false;
            }
            true
        });
        permitted
    }

    /// Chooses a leaf size for a missing translation without changing the
    /// MappingGroup's long-term THP policy.
    ///
    /// A missing PTE inside a split PMD must be faulted as one base page.  It
    /// is safe to retry the policy-sized mapping only when the complete policy
    /// unit belongs to this VMA and no sibling PTE is still installed.  This
    /// is the same distinction Linux makes between a none PMD eligible for a
    /// new THP and a deposited PTE table containing a split folio.
    fn missing_fault_page_size(
        &self,
        vaddr: VirtAddr,
        vma_range: VirtAddrRange,
        policy_size: usize,
    ) -> StarryResult<usize> {
        if policy_size == PAGE_SIZE_4K {
            return Ok(PAGE_SIZE_4K);
        }
        if policy_size < PAGE_SIZE_4K
            || !policy_size.is_power_of_two()
            || !policy_size.is_multiple_of(PAGE_SIZE_4K)
        {
            return Err(StarryError::BadState);
        }

        let policy_start = vaddr.align_down(policy_size);
        let policy_range = VirtAddrRange::try_from_start_size(policy_start, policy_size)
            .ok_or(StarryError::BadState)?;
        if !vma_range.contains_range(policy_range) {
            return Ok(PAGE_SIZE_4K);
        }

        // Any occupied sibling proves that this policy unit already owns a
        // base-page table. Replacing it with a huge leaf would overwrite live
        // or retained mappings and their rmap ownership. Follow allocated
        // page-table paths instead of issuing 512 base-page queries.
        if self
            .pt
            .walk_occupied_range(policy_range.start, policy_range.end)
            .next()
            .is_some()
        {
            return Ok(PAGE_SIZE_4K);
        }
        Ok(policy_size)
    }

    /// Grow a private anonymous stack only through a hole immediately
    /// below it. Keep a guard gap to the preceding accessible mapping.
    fn grow_down_on_fault(&mut self, addr: VirtAddr, access: PageFaultFlags) -> bool {
        if !self.layout.range().contains(addr) {
            return false;
        }
        let start = addr.align_down_4k();
        let Some(stack) = self.vma_root.iter().find(|v| v.start() > start) else {
            return false;
        };
        let Some(top) = stack.advice_policy.grow_down_top else {
            return false;
        };
        if !stack.flags().contains(MappingFlags::from(access)) || top <= stack.start() {
            return false;
        }
        let Ok(Some(current)) = crate::task::try_current_user_task() else {
            return false;
        };
        let thread = current.as_thread();
        let limit = thread
            .proc_data
            .rlimit_current(linux_raw_sys::general::RLIMIT_STACK);
        if (top - start) as u64 > limit {
            return false;
        }
        let guard = VirtAddr::from(start.as_usize().saturating_sub(256 * PAGE_SIZE_4K));
        if self.vma_root.iter().any(|v| {
            v.end() > guard
                && v.start() < start
                && v.flags()
                    .intersects(MappingFlags::READ | MappingFlags::WRITE | MappingFlags::EXECUTE)
        }) {
            return false;
        }
        let lock_limit = stack.lock_mode.is_locked().then(|| {
            MemlockLimit::for_mapping(
                thread
                    .proc_data
                    .rlimit_current(linux_raw_sys::general::RLIMIT_MEMLOCK),
                thread.cred().has_cap_ipc_lock(),
            )
        });
        let mut publication = MappingPublication::mmap(false, stack.lock_mode, lock_limit);
        publication.advice_policy = stack.advice_policy;
        publication.huge_page_advice = stack.huge_page_advice;
        self.map_with_permissions_publication(
            start,
            stack.start() - start,
            MappingPermissions {
                current: stack.flags(),
                reported: stack.reported_flags(),
                maximum: stack.max_flags(),
            },
            stack.lock_mode == VmaLockMode::Locked,
            MappingOperation::new_alloc(start, PAGE_SIZE_4K, ""),
            publication,
        )
        .is_ok()
    }

    #[inline(always)]
    fn plan_page_fault(
        &self,
        vaddr: VirtAddr,
        access_flags: PageFaultFlags,
        thp_mode: TransparentHugePageMode,
    ) -> Result<PageFaultPlan, FaultResult> {
        if self.mutation_gate.needs_repair() {
            // An indeterminate publication retains its owners in quarantine.
            // Neither a present PTE nor another allocation proves it usable.
            return Err(FaultResult::Sigbus(BusCode::ObjErr));
        }
        if !self.layout.range().contains(vaddr) {
            return Err(FaultResult::Unmapped);
        }
        let access_flags = MappingFlags::from(access_flags);
        let Some(entry) = self.vma_root.lookup_entry_ref(vaddr) else {
            return Err(FaultResult::Unmapped);
        };
        let vma = entry.snapshot();
        let flags = vma.rights;
        if !flags.contains(access_flags) {
            return Err(FaultResult::PermissionDenied);
        }
        let Some(policy_size) = vma
            .group
            .page_policy
            .fault_leaf_size(vma.huge_page_advice, thp_mode)
        else {
            return Err(FaultResult::Unmapped);
        };
        // A huge zero-fill fault must never cover a nonresident swap entry.
        let policy_size = if policy_size > PAGE_SIZE_4K && !self.swapped_pages.is_empty() {
            let policy_range =
                VirtAddrRange::from_start_size(vaddr.align_down(policy_size), policy_size);
            if self
                .swapped_pages
                .range(policy_range.start..policy_range.end)
                .next()
                .is_some()
            {
                PAGE_SIZE_4K
            } else {
                policy_size
            }
        } else {
            policy_size
        };
        let base_va = vaddr.align_down_4k();
        let fault_fallback = if vma.group.page_policy.permits_fault_fallback() {
            FaultFallback::BasePage
        } else {
            FaultFallback::Forbidden
        };
        // Probe and plan the base leaf in one page-table walk. For a present
        // large leaf this returns the leaf-base PA directly without a second walk.
        let (preimage, page_size, page_start, map_plans) = match self.pt.plan_fault_leaf(base_va) {
            Ok(FaultLeafProbe::Mapped {
                paddr,
                config,
                page_size,
            }) => (
                FaultPteSnapshot::Mapped {
                    paddr,
                    flags: config,
                    page_size,
                },
                page_size,
                vaddr.align_down(page_size),
                None,
            ),
            Ok(FaultLeafProbe::Vacant(base_plan)) => {
                let page_size = if policy_size == PAGE_SIZE_4K {
                    PAGE_SIZE_4K
                } else {
                    match self.missing_fault_page_size(vaddr, vma.range, policy_size) {
                        Ok(size) => size,
                        Err(error) => {
                            warn!("could not classify page-fault leaf for {vaddr:?}: {error}");
                            return Err(FaultResult::Retry);
                        }
                    }
                };
                let page_start = vaddr.align_down(page_size);
                let map_plans = if page_size == PAGE_SIZE_4K {
                    PageFaultMapPlans {
                        preferred: base_plan,
                        fallback: None,
                    }
                } else {
                    let preferred = match self.pt.plan_map_page(page_start, page_size) {
                        Ok(plan) => plan,
                        Err(error) => {
                            warn!("could not plan page-table path for {page_start:?}: {error}");
                            return Err(FaultResult::Retry);
                        }
                    };
                    let fallback = if fault_fallback == FaultFallback::BasePage {
                        Some(base_plan)
                    } else {
                        None
                    };
                    PageFaultMapPlans {
                        preferred,
                        fallback,
                    }
                };
                (
                    FaultPteSnapshot::NotMapped,
                    page_size,
                    page_start,
                    Some(map_plans),
                )
            }
            Err(error) => {
                warn!("could not probe/plan page-fault PTE at {vaddr:?}: {error}");
                return Err(FaultResult::Retry);
            }
        };
        let Some(range) = VirtAddrRange::try_from_start_size(page_start, page_size) else {
            return Err(FaultResult::Unmapped);
        };
        let request = match PopulateRequest::fault(range, page_size, vaddr, fault_fallback) {
            Ok(request) => request,
            Err(_) => return Err(FaultResult::Unmapped),
        };
        let mapped_page = if matches!(preimage, FaultPteSnapshot::Mapped { .. }) {
            self.mapping_slots
                .get(&MappingSlotKey {
                    space_id: self.id,
                    va: page_start,
                })
                .map(|slot| slot.page.clone())
        } else {
            None
        };
        let swapped = if self.swapped_pages.is_empty() {
            None
        } else {
            self.swapped_pages.get(&page_start).cloned()
        };
        Ok(PageFaultPlan {
            base_epoch: self.vm_epoch(),
            space_id: self.id,
            vaddr,
            range,
            vma_flags: flags,
            access_flags,
            entry: entry.clone(),
            request,
            preimage,
            map_plans,
            mapped_page,
            swapped,
        })
    }

    fn fault_should_retry(file_backed: bool, error: &StarryError) -> bool {
        matches!(error, StarryError::ResourceBusy)
            || (file_backed
                && matches!(error, StarryError::Vfs(axfs_ng_vfs::VfsError::ResourceBusy)))
    }

    fn fault_out_of_memory(error: &StarryError) -> bool {
        matches!(
            error,
            StarryError::NoMemory
                | StarryError::Paging(PagingError::NoMemory)
                | StarryError::Vfs(axfs_ng_vfs::VfsError::NoMemory)
        )
    }

    fn classify_fault_error(file_backed: bool, error: StarryError) -> FaultResult {
        if Self::fault_out_of_memory(&error) {
            return FaultResult::NoMemory;
        }
        if Self::fault_should_retry(file_backed, &error) {
            return FaultResult::Retry;
        }
        if !file_backed {
            return FaultResult::Unmapped;
        }
        match error {
            StarryError::BadAddress => FaultResult::Sigbus(BusCode::AdrErr),
            StarryError::Io | StarryError::Vfs(_) => FaultResult::Sigbus(BusCode::ObjErr),
            _ => FaultResult::Unmapped,
        }
    }

    fn prepare_fault_materialization(
        plan: &PageFaultPlan,
        mm: Option<&MmPin>,
        request: PopulateRequest,
    ) -> Result<FaultMaterialization, FaultResult> {
        if let Some(page) = &plan.swapped {
            return plan
                .entry
                .operation()
                .prepare_swap_fault(plan.range.start, plan.vma_flags, page)
                .map_err(|error| Self::classify_fault_error(true, error));
        }
        match plan.entry.operation().prepare_fault(
            plan.space_id,
            mm,
            request,
            plan.vma_flags,
            plan.access_flags,
            plan.preimage,
            plan.mapped_page.as_ref(),
        ) {
            Ok(materialization) => Ok(materialization),
            Err(error) => {
                let file_backed = plan.entry.operation().is_file_backed();
                if Self::fault_should_retry(file_backed, &error) {
                    debug!("retrying page fault for {:?}: {:?}", plan.vaddr, error);
                    return Err(FaultResult::Retry);
                }
                // The outer user-fault path diagnoses terminal OOM after
                // dropping MM locks. Avoid constructing a descriptor here.
                if Self::fault_out_of_memory(&error) {
                    return Err(FaultResult::NoMemory);
                }
                warn!(
                    "failed to prepare page fault for {:?} ({:?}): {error}; access={:?}, \
                     request={request:?}, preimage={:?}, descriptor={:?}, epoch={:?}, \
                     allocator_available_bytes={}",
                    plan.vaddr,
                    plan.vma_flags,
                    plan.access_flags,
                    plan.preimage,
                    plan.entry.operation().vma_descriptor(plan.vaddr),
                    plan.base_epoch,
                    ax_alloc::global_allocator().available_bytes(),
                );
                Err(Self::classify_fault_error(file_backed, error))
            }
        }
    }

    fn cancel_fault_materialization(
        plan: &PageFaultPlan,
        materialization: FaultMaterialization,
    ) -> Result<(), FaultResult> {
        plan.entry
            .operation()
            .cancel_prepared_fault_publication(materialization)
            .map_err(|error| {
                warn!(
                    "failed to cancel prepared page fault for {:?}: {error}",
                    plan.vaddr
                );
                FaultResult::Retry
            })
    }

    #[inline(always)]
    fn prepare_page_fault(plan: PageFaultPlan) -> Result<PreparedPageFault, FaultResult> {
        #[cfg(feature = "venuos-fault-metrics")]
        let prof_key = plan.space_id.get();
        #[cfg(feature = "venuos-fault-metrics")]
        let materialization_timer = Timer::start();
        let materialization = Self::prepare_fault_materialization(&plan, None, plan.request)?;
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = materialization_timer {
            timer.finish(Stage::FaultPrepareMaterialization, prof_key);
        }
        #[cfg(feature = "venuos-fault-metrics")]
        let deposit_timer = Timer::start();
        let result = Self::prepare_fault_deposit(plan, materialization);
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = deposit_timer {
            timer.finish(Stage::FaultPrepareDeposit, prof_key);
        }
        result
    }

    #[inline(always)]
    fn prepare_fault_deposit_in_place(
        plan: &mut PageFaultPlan,
        materialization: &mut FaultMaterialization,
    ) -> Result<Option<PageTableMapDeposit>, FaultResult> {
        let installed_owner = materialization.owner().and_then(|owner| {
            (owner.transition == PteOwnerTransition::Installed).then_some((
                owner.va,
                owner.paddr,
                owner.page_size,
            ))
        });
        let Some((owner_va, owner_paddr, owner_page_size)) = installed_owner else {
            return Ok(None);
        };
        let Some(plans) = plan.map_plans.take() else {
            let mat = core::mem::replace(materialization, FaultMaterialization::empty());
            Self::cancel_fault_materialization(plan, mat)?;
            return Err(FaultResult::Retry);
        };
        let PageFaultMapPlans {
            preferred,
            mut fallback,
        } = plans;
        let preferred_selected =
            preferred.vaddr() == owner_va && preferred.page_size() == owner_page_size;
        let fallback_selected = fallback.as_ref().is_some_and(|fallback| {
            fallback.vaddr() == owner_va && fallback.page_size() == owner_page_size
        });
        if !preferred_selected && !fallback_selected {
            let mat = core::mem::replace(materialization, FaultMaterialization::empty());
            Self::cancel_fault_materialization(plan, mat)?;
            return Err(FaultResult::Retry);
        }
        let Some(flags) = materialization.pte_flags() else {
            let mat = core::mem::replace(materialization, FaultMaterialization::empty());
            Self::cancel_fault_materialization(plan, mat)?;
            return Err(FaultResult::Retry);
        };

        if fallback_selected {
            let Some(fallback_request) = plan.request.into_base_page_fallback() else {
                let mat = core::mem::replace(materialization, FaultMaterialization::empty());
                Self::cancel_fault_materialization(plan, mat)?;
                return Err(FaultResult::Retry);
            };
            plan.request = fallback_request;
            plan.range = fallback_request.range();
            let Some(fallback) = fallback.take() else {
                let mat = core::mem::replace(materialization, FaultMaterialization::empty());
                Self::cancel_fault_materialization(plan, mat)?;
                return Err(FaultResult::Retry);
            };
            match fallback.prepare(owner_paddr, flags) {
                Ok(deposit) => Ok(Some(deposit)),
                Err(error) => {
                    if !matches!(error, PagingError::NoMemory) {
                        warn!(
                            "could not prepare fallback page-table path for {owner_va:?}: {error}"
                        );
                    }
                    let mat = core::mem::replace(materialization, FaultMaterialization::empty());
                    Self::cancel_fault_materialization(plan, mat)?;
                    Err(Self::classify_fault_error(false, error.into()))
                }
            }
        } else {
            match preferred.prepare(owner_paddr, flags) {
                Ok(deposit) => Ok(Some(deposit)),
                Err(PagingError::NoMemory) if fallback.is_some() => {
                    let mat = core::mem::replace(materialization, FaultMaterialization::empty());
                    Self::cancel_fault_materialization(plan, mat)?;
                    let Some(fallback_request) = plan.request.into_base_page_fallback() else {
                        return Err(FaultResult::Retry);
                    };
                    plan.request = fallback_request;
                    plan.range = fallback_request.range();
                    *materialization =
                        Self::prepare_fault_materialization(plan, None, fallback_request)?;
                    let Some(owner) = materialization.owner() else {
                        let mat = core::mem::replace(materialization, FaultMaterialization::empty());
                        Self::cancel_fault_materialization(plan, mat)?;
                        return Err(FaultResult::Retry);
                    };
                    let Some(fallback) = fallback.take() else {
                        let mat = core::mem::replace(materialization, FaultMaterialization::empty());
                        Self::cancel_fault_materialization(plan, mat)?;
                        return Err(FaultResult::Retry);
                    };
                    if owner.transition != PteOwnerTransition::Installed
                        || owner.va != fallback.vaddr()
                        || owner.page_size != fallback.page_size()
                    {
                        let mat = core::mem::replace(materialization, FaultMaterialization::empty());
                        Self::cancel_fault_materialization(plan, mat)?;
                        return Err(FaultResult::Retry);
                    }
                    let Some(flags) = materialization.pte_flags() else {
                        let mat = core::mem::replace(materialization, FaultMaterialization::empty());
                        Self::cancel_fault_materialization(plan, mat)?;
                        return Err(FaultResult::Retry);
                    };
                    match fallback.prepare(owner.paddr, flags) {
                        Ok(deposit) => Ok(Some(deposit)),
                        Err(error) => {
                            if !matches!(error, PagingError::NoMemory) {
                                warn!(
                                    "could not prepare base-page table path for {:?}: {error}",
                                    owner.va
                                );
                            }
                            let mat =
                                core::mem::replace(materialization, FaultMaterialization::empty());
                            Self::cancel_fault_materialization(plan, mat)?;
                            Err(Self::classify_fault_error(false, error.into()))
                        }
                    }
                }
                Err(error) => {
                    if !matches!(error, PagingError::NoMemory) {
                        warn!("could not prepare page-table path for {owner_va:?}: {error}");
                    }
                    let mat = core::mem::replace(materialization, FaultMaterialization::empty());
                    Self::cancel_fault_materialization(plan, mat)?;
                    Err(Self::classify_fault_error(false, error.into()))
                }
            }
        }
    }

    #[inline(always)]
    fn prepare_fault_deposit(
        mut plan: PageFaultPlan,
        mut materialization: FaultMaterialization,
    ) -> Result<PreparedPageFault, FaultResult> {
        let map_deposit = Self::prepare_fault_deposit_in_place(&mut plan, &mut materialization)?;
        Ok(PreparedPageFault {
            plan,
            materialization,
            map_deposit,
        })
    }

    fn page_fault_plan_vma_and_epoch_current(&self, plan: &PageFaultPlan) -> bool {
        self.vm_epoch() == plan.base_epoch && self.page_fault_vma_is_current(plan)
    }

    fn page_fault_plan_is_current(&self, plan: &PageFaultPlan) -> bool {
        if self.vm_epoch() != plan.base_epoch {
            return false;
        }
        if plan.preimage == FaultPteSnapshot::NotMapped && plan.range.size() == PAGE_SIZE_4K {
            // A non-present software leaf still owns its slot. Only a truly
            // vacant entry may use the empty rollback snapshot below.
            if !matches!(
                self.pt.query_occupied(plan.range.start),
                Err(PagingError::NotMapped)
            ) {
                return false;
            }
        } else if !plan.preimage.matches(plan.range.start, &self.pt) {
            return false;
        }
        self.page_fault_vma_is_current(plan)
    }

    fn page_fault_vma_is_current(&self, plan: &PageFaultPlan) -> bool {
        self.vma_root
            .lookup_entry_ref(plan.vaddr)
            .is_some_and(|entry| {
                entry.snapshot().rights == plan.vma_flags
                    && entry.snapshot().range.contains_range(plan.range)
                    && entry.operation().mapping_id() == plan.entry.operation().mapping_id()
            })
    }

    fn apply_prepared_page_fault(
        &mut self,
        attempt: &mut PageFaultApplyAttempt,
    ) -> PageFaultApplyOutcome {
        let fresh_base_install = {
            let prepared = attempt.prepared();
            prepared.plan.preimage == FaultPteSnapshot::NotMapped
                && prepared.plan.range.size() == PAGE_SIZE_4K
                && prepared
                    .materialization
                    .owner()
                    .is_some_and(|owner| owner.transition == PteOwnerTransition::Installed)
        };
        // For a fresh 4 KiB install, `try_map_page_with_slot` atomically
        // revalidates the captured page-table prefix and verifies that the leaf
        // slot is unused before modifying any PTE, avoiding a redundant walk.
        let plan_current = if fresh_base_install {
            self.page_fault_plan_vma_and_epoch_current(&attempt.prepared().plan)
        } else {
            self.page_fault_plan_is_current(&attempt.prepared().plan)
        };
        if !plan_current {
            return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
        }

        let (pages, file_backed, vaddr, vma_flags, range, access_flags, fault_preimage) = {
            let prepared = attempt.prepared();
            (
                prepared.materialization.satisfied_pages(),
                prepared.plan.entry.operation().is_file_backed(),
                prepared.plan.vaddr,
                prepared.plan.vma_flags,
                prepared.plan.range,
                prepared.plan.access_flags,
                prepared.plan.preimage,
            )
        };
        if pages == 0 {
            let result = if file_backed {
                FaultResult::Sigbus(BusCode::AdrErr)
            } else {
                warn!("no pages prepared for {vaddr:?} ({vma_flags:?})");
                FaultResult::Unmapped
            };
            return PageFaultApplyOutcome::Cancel(result);
        }
        if attempt.prepared().materialization.owner().is_none() {
            return PageFaultApplyOutcome::Cancel(FaultResult::Handled);
        }
        let (owner_va, owner_paddr, owner_page_size, owner_transition, desired_flags) = {
            let prepared = attempt.prepared();
            let owner = prepared
                .materialization
                .owner()
                .expect("checked fault owner must remain present");
            let Some(desired_flags) = prepared.materialization.pte_flags() else {
                return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
            };
            (
                owner.va,
                owner.paddr,
                owner.page_size,
                owner.transition,
                desired_flags,
            )
        };
        #[cfg(feature = "venuos-fault-metrics")]
        let prepare_mutation_timer = Timer::start();
        // The MM lock has not been dropped since page_fault_plan_is_current
        // proved this one base page vacant. Verify reverse ownership as well
        // (including a preceding huge slot). No range walk or slot vectors
        // are needed for an empty leaf. Keep full rollback for COW and swap.
        let base_epoch = self.vm_epoch();
        let mut slot_verified_vacant = false;
        let mapping_preimage = if fault_preimage == FaultPteSnapshot::NotMapped
            && range.size() == PAGE_SIZE_4K
            && (self.swapped_pages.is_empty() || !self.swapped_pages.contains_key(&range.start))
        {
            if !self.has_huge_mapping_slots {
                if self.mapping_slots.contains_key(&MappingSlotKey {
                    space_id: self.id,
                    va: range.start,
                }) {
                    return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
                }
                slot_verified_vacant = true;
            } else if self.mapping_slots_overlapping(range).next().is_some() {
                return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
            } else {
                slot_verified_vacant = true;
            }
            MappingPreimage {
                vma_root: self.vma_root.clone(),
                vm_stat: self.vm_stat.snapshot(),
                leaves: Vec::new(),
                swapped: Vec::new(),
            }
        } else {
            match self.capture_mapping_preimage(range) {
                Ok(preimage) => preimage,
                Err(error) => {
                    warn!("could not retain page-fault preimage for {vaddr:?}: {error}");
                    return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
                }
            }
        };
        let replaces_owner = owner_transition == PteOwnerTransition::Replaced;
        let retired_owners = if replaces_owner {
            match self.prepare_retired_mapping_owners(range) {
                Ok(owners) => Some(owners),
                Err(error) => {
                    warn!("could not reserve page-fault retire owners for {vaddr:?}: {error}");
                    return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
                }
            }
        } else {
            None
        };
        let lazy_free_page = (access_flags.contains(MappingFlags::WRITE)
            && fault_preimage != FaultPteSnapshot::NotMapped)
            .then(|| {
                self.mapping_slots
                    .get(&MappingSlotKey {
                        space_id: self.id,
                        va: owner_va,
                    })
                    .filter(|slot| slot.page.state() == PageState::LazyFree)
                    .map(|slot| slot.page.clone())
            })
            .flatten();
        let fresh_install = matches!(fault_preimage, FaultPteSnapshot::NotMapped)
            && owner_transition == PteOwnerTransition::Installed;
        let Some(tlb_range) = TlbRange::new(range.start, range.size()) else {
            return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
        };
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = prepare_mutation_timer {
            timer.finish(Stage::FaultApplyPrepareMutation, self.id.get());
        }
        // A software-empty PTE can still have an older cached translation
        // after a failed discard shootdown. Check before touching the PTE or
        // publishing its new owner; commit repeats the non-cancellable check.
        // The outer MM mutex excludes new publishers until this apply ends.
        if fresh_install
            && let Some(request) = self
                .mutation_gate
                .pending_overlap_single_range(self.id, tlb_range)
        {
            return PageFaultApplyOutcome::CancelPendingTlb {
                request,
                targets: self.tlb_targets(),
            };
        }
        let Some(retire_epoch) = base_epoch.checked_next() else {
            return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
        };

        if owner_transition == PteOwnerTransition::Installed
            && attempt.prepared().map_deposit.is_none()
        {
            return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
        }
        let prepared = attempt.prepared();
        let owner_page = prepared
            .materialization
            .owner()
            .expect("prepared fault retains its provider until publication")
            .page
            .clone();
        let entry_ref = prepared.plan.entry.clone();
        #[cfg(feature = "venuos-fault-metrics")]
        let observation = venuos_fault_metrics::Timer::start().and_then(|_| {
            if !fresh_install
                || owner_page_size != PAGE_SIZE_4K
                || access_flags.contains(MappingFlags::WRITE)
                || !vma_flags.contains(MappingFlags::READ)
            {
                return None;
            }
            let entry = self.vma_root.lookup_entry(vaddr)?;
            let block = owner_va.as_usize()
                & !(PAGE_SIZE_4K * venuos_fault_metrics::around::WINDOW_PAGES - 1);
            let mut missing = 0_u16;
            for bit in 0..venuos_fault_metrics::around::WINDOW_PAGES {
                let address = VirtAddr::from(block + bit * PAGE_SIZE_4K);
                if entry.snapshot().range.contains(address)
                    && FaultPteSnapshot::NotMapped.matches(address, &self.pt)
                {
                    missing |= 1 << bit;
                }
            }
            venuos_fault_metrics::around::FaultAround::start(
                self.id.get(),
                entry_ref.operation().mapping_id().get(),
                owner_va.as_usize() as u64,
                missing,
            )
        });
        #[cfg(feature = "venuos-fault-metrics")]
        let pte_timer = Timer::start();
        let apply_result = entry_ref
            .operation()
            .with_current_page_backing(
                &owner_page,
                #[cfg(feature = "venuos-fault-metrics")]
                observation,
                || {
                    let _structure = (owner_transition == PteOwnerTransition::Installed)
                        .then(|| self.pte_domain.lock_structure());
                    self.pte_domain.with_locked_range(range, || {
                        let pt = &mut self.pt;
                        let result = match owner_transition {
                            PteOwnerTransition::Installed => {
                                // `try_map_page_with_slot` revalidates the entire
                                // captured prefix and checks that the target leaf
                                // is unused in one walk, avoiding a second query.
                                owner_page.prepare_executable_mapping(
                                    owner_paddr,
                                    owner_page_size,
                                    desired_flags,
                                );
                                pt.try_map_page_with_slot(&mut attempt.prepared_mut().map_deposit)
                                    .map(|()| owner_page_size)
                            }
                            PteOwnerTransition::Replaced | PteOwnerTransition::Updated => {
                                if !fault_preimage.matches(range.start, pt) {
                                    Err(PagingError::stale_map_deposit(owner_va))
                                } else {
                                    owner_page.prepare_executable_mapping(
                                        owner_paddr,
                                        owner_page_size,
                                        desired_flags,
                                    );
                                    pt.remap_page(owner_va, owner_paddr, desired_flags)
                                }
                            }
                        };
                        result.and_then(|installed_size| {
                            (installed_size == owner_page_size)
                                .then_some(installed_size)
                                .ok_or(PagingError::NotMapped)
                        })
                    })
                },
            )
            .and_then(|result| result.ok_or(PagingError::stale_map_deposit(owner_va)));
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = pte_timer {
            timer.finish(Stage::FaultApplyPte, self.id.get());
        }
        if let Err(error) = apply_result {
            if fresh_install && matches!(error, PagingError::StaleMapDeposit { .. }) {
                return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
            }
            warn!("could not apply prepared page fault for {vaddr:?}: {error}");
            if fault_preimage.matches(range.start, &self.pt) {
                return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
            }
            if self
                .restore_mapping_preimage(range, mapping_preimage)
                .is_ok()
            {
                return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
            } else {
                self.mutation_gate.mark_needs_repair();
            }
            return PageFaultApplyOutcome::NeedsRepair(FaultResult::Retry);
        }

        let pte_delta = PteDelta {
            mapped: u32::try_from(pages).unwrap_or(u32::MAX),
            ..PteDelta::default()
        };
        #[cfg(feature = "venuos-fault-metrics")]
        let owner_publish_timer = Timer::start();
        let publication = match self.publish_prepared_fault_owner(
            entry_ref.operation(),
            range,
            &attempt.prepared().materialization,
            true,
            slot_verified_vacant && owner_va == range.start && owner_page_size == PAGE_SIZE_4K,
        ) {
            Ok(publication) => publication,
            Err(error) => {
                warn!("could not publish prepared page owner for {vaddr:?}: {error}");
                if self
                    .restore_mapping_preimage(range, mapping_preimage)
                    .is_err()
                {
                    self.mutation_gate.mark_needs_repair();
                    return PageFaultApplyOutcome::NeedsRepair(FaultResult::Retry);
                }
                return PageFaultApplyOutcome::Cancel(FaultResult::Retry);
            }
        };
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = owner_publish_timer {
            timer.finish(Stage::FaultApplyOwnerPublish, self.id.get());
        }
        let was_swapped = attempt.prepared().plan.swapped.is_some();
        debug_assert!(attempt.prepared().map_deposit.is_none());
        // Clear the prepared token in place rather than moving 408 bytes out.
        attempt.prepared = None;
        if let Some(page) = &lazy_free_page
            && !page.clear_lazy_free()
        {
            if self
                .restore_mapping_preimage(range, mapping_preimage)
                .is_err()
            {
                self.mutation_gate.mark_needs_repair();
            }
            return PageFaultApplyOutcome::Complete(FaultResult::Retry);
        }
        if let Some(owners) = retired_owners {
            self.park_retired_mapping_owners(retire_epoch, owners);
        }
        #[cfg(feature = "venuos-fault-metrics")]
        let commit_timer = Timer::start();
        let outcome = match self.publish_single_fault_mutation(
            base_epoch,
            tlb_range,
            fresh_install,
            pte_delta,
            publication.mapping_delta,
            publication.resident_delta,
            || {
                if owner_page_size == PAGE_SIZE_4K {
                    ax_cpu::mmu::flush_tlb(Some(owner_va));
                } else {
                    ax_cpu::mmu::flush_tlb_range(owner_va, owner_page_size);
                }
            },
        ) {
            Ok((MutationPublication::Complete, _local_flushed)) => {
                if was_swapped {
                    self.finish_swap_in(owner_va);
                }
                if replaces_owner {
                    self.release_retired_mapping_owners(retire_epoch);
                }
                PageFaultApplyOutcome::Complete(FaultResult::Handled)
            }
            Ok((MutationPublication::PendingTlb, _)) => {
                if was_swapped {
                    self.finish_swap_in(owner_va);
                }
                let Some(request) = self.mutation_gate.pending_request(self.id, retire_epoch)
                else {
                    self.mutation_gate.mark_needs_repair();
                    return PageFaultApplyOutcome::Complete(FaultResult::Retry);
                };
                PageFaultApplyOutcome::PendingTlb {
                    request,
                    targets: self.tlb_targets(),
                }
            }
            Err(CommitMutationError::Unpublished(error)) => {
                warn!("page-fault publication for {vaddr:?} failed before publish: {error}");
                if self
                    .restore_mapping_preimage(range, mapping_preimage)
                    .is_err()
                {
                    self.mutation_gate.mark_needs_repair();
                } else {
                    if replaces_owner {
                        self.release_retired_mapping_owners(retire_epoch);
                    }
                    if let Some(page) = &lazy_free_page
                        && !page.mark_lazy_free()
                    {
                        self.mutation_gate.mark_needs_repair();
                    }
                }
                PageFaultApplyOutcome::Complete(FaultResult::Retry)
            }
            Err(CommitMutationError::PublishedPendingTlb(error)) => {
                warn!("unexpected synchronous TLB result for page fault {vaddr:?}: {error}");
                let Some(request) = self.mutation_gate.pending_request(self.id, retire_epoch)
                else {
                    self.mutation_gate.mark_needs_repair();
                    return PageFaultApplyOutcome::Complete(FaultResult::Retry);
                };
                PageFaultApplyOutcome::PendingTlb {
                    request,
                    targets: self.tlb_targets(),
                }
            }
        };
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = commit_timer {
            timer.finish(Stage::FaultApplyCommit, self.id.get());
        }
        outcome
    }

    /// Synchronous population wrapper. Ordinary faults use `MmPin` to prepare
    /// and service TLB requests outside the address-space mutex.
    fn handle_page_fault_result(
        &mut self,
        vaddr: VirtAddr,
        access_flags: PageFaultFlags,
    ) -> FaultResult {
        let plan =
            match self.plan_page_fault(vaddr, access_flags, TransparentHugePageMode::default()) {
                Ok(plan) => plan,
                Err(result) => return result,
            };
        let prepared = match Self::prepare_page_fault(plan) {
            Ok(prepared) => prepared,
            Err(result) => return result,
        };
        let mut attempt = prepared.into_apply_attempt();
        let result = match self.apply_prepared_page_fault(&mut attempt) {
            PageFaultApplyOutcome::Complete(result) => result,
            PageFaultApplyOutcome::Cancel(result) => {
                if attempt.cancel().is_ok() {
                    result
                } else {
                    FaultResult::Retry
                }
            }
            PageFaultApplyOutcome::NeedsRepair(result) => {
                attempt.release_to_repair_state();
                result
            }
            PageFaultApplyOutcome::CancelPendingTlb { request, targets } => {
                if attempt.cancel().is_ok()
                    && Self::flush_tlb_requests(core::slice::from_ref(&request), &targets).is_ok()
                {
                    let _ = self.acknowledge_tlb_requests(core::slice::from_ref(&request));
                }
                FaultResult::Retry
            }
            PageFaultApplyOutcome::PendingTlb { request, targets } => {
                if Self::flush_tlb_requests(core::slice::from_ref(&request), &targets).is_ok()
                    && self
                        .acknowledge_tlb_requests(core::slice::from_ref(&request))
                        .is_ok()
                {
                    FaultResult::Handled
                } else {
                    FaultResult::Retry
                }
            }
        };
        complete_page_fault_with(
            matches!(result, FaultResult::Handled),
            vaddr,
            ax_cpu::mmu::update_mmu_cache,
        );
        result
    }

    fn prepare_fork_parent_mutation(&self) -> PreparedForkParentMutation {
        PreparedForkParentMutation {
            mutation: self.prepare_mutation(),
            ptes: Vec::new(),
            ranges: Vec::new(),
        }
    }

    fn rollback_fork_parent_ptes(
        cursor: &mut PageTable,
        applied: &[ForkParentPteProtection],
    ) -> bool {
        let mut complete = true;
        for protection in applied.iter().rev() {
            let current_matches =
                cursor
                    .query(protection.va)
                    .is_ok_and(|(paddr, flags, page_size)| {
                        paddr == protection.paddr
                            && flags == protection.protected_flags
                            && page_size == protection.page_size
                    });
            if !current_matches
                || cursor
                    .protect_page(protection.va, protection.original_flags)
                    .is_err()
            {
                complete = false;
            }
        }
        complete
    }

    /// Applies and publishes the parent half of fork after the child is fully
    /// prepared but still unreachable by the scheduler.
    fn apply_fork_parent_mutation(&mut self, prepared: PreparedForkParentMutation) -> StarryResult {
        let PreparedForkParentMutation {
            mutation,
            ptes,
            ranges,
        } = prepared;
        let pt = &mut self.pt;
        let pte_stripes = self.pte_domain.lock_ranges(&ranges);
        // The outer `&mut self` excludes other address-space mutations,
        // and `pte_stripes` covers every captured parent leaf in ascending
        // stripe order.
        let cursor = pt;
        for (applied, protection) in ptes.iter().enumerate() {
            let preimage_matches =
                cursor
                    .query(protection.va)
                    .is_ok_and(|(paddr, flags, page_size)| {
                        paddr == protection.paddr
                            && flags == protection.original_flags
                            && page_size == protection.page_size
                    });
            if !preimage_matches
                || cursor
                    .protect_page(protection.va, protection.protected_flags)
                    .is_err()
            {
                if !Self::rollback_fork_parent_ptes(cursor, &ptes[..applied]) {
                    self.mutation_gate.mark_needs_repair();
                    return Err(StarryError::BadState);
                }
                return Err(StarryError::BadState);
            }
        }
        drop(pte_stripes);

        // Publication freezes the live active-CPU mask and does not return
        // success until every CPU that could have cached a writable parent
        // translation has acknowledged the shootdown.  A failure before
        // publication consumes the retained PTE preimage; a post-publication
        // shootdown failure must keep the read-only state visible.
        match self.commit_mutation_classified(mutation) {
            Ok(()) => Ok(()),
            Err(CommitMutationError::PublishedPendingTlb(error)) => Err(error),
            Err(CommitMutationError::Unpublished(error)) => {
                let pt = &mut self.pt;
                let _pte_stripes = self.pte_domain.lock_ranges(&ranges);
                // Disjoint field borrows exclude competing address-space
                // mutations and the ordered stripe cursor covers every leaf
                // whose preimage is restored below.
                let restored = Self::rollback_fork_parent_ptes(pt, &ptes);
                if restored {
                    self.mutation_gate.clear_repair();
                    Err(error)
                } else {
                    self.mutation_gate.mark_needs_repair();
                    Err(StarryError::BadState)
                }
            }
        }
    }

    fn abort_unpublished_clone(child: &mut Self) -> StarryResult {
        match child.reset_uninstalled_for_loader() {
            Ok(()) => Ok(()),
            Err(error)
                if child.vma_root.is_empty()
                    && child.mapping_slots.is_empty()
                    && child.pending_retired_mapping_batches() == 0 =>
            {
                // A prior child-only bookkeeping failure can leave its gate in
                // NeedsRepair, causing the final epoch bump to fail after clear
                // already removed every owned mapping. The object is still
                // safe to drop because it was never installed or published.
                warn!(
                    "unpublished fork child cleared all mappings but could not publish cleanup \
                     epoch: {error}"
                );
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Attempts to clone the current address space into a new one.
    ///
    /// This method creates a new empty address space with the same base and
    /// size, then iterates over all memory areas in the original address
    /// space to copy or share their mappings into the new one.
    ///
    /// Memfd shared-writable deltas are prepared while the unpublished child
    /// is built and applied only after the child's receipt is published.
    /// (`CLONE_VM` shares one address space and does not duplicate VMAs here.)
    pub fn try_clone(&mut self) -> StarryResult<Arc<Mutex<Self>>> {
        self.try_clone_traced(&mut Default::default())
    }

    pub(crate) fn try_clone_traced(
        &mut self,
        trace: &mut crate::task::fork_trace::ForkTrace,
    ) -> StarryResult<Arc<Mutex<Self>>> {
        trace.mm = self.id.get();
        trace.stage = "mm/try_clone/parent_prepare";
        #[cfg(feature = "venuos-fault-metrics")]
        let prof_key = self.id.get();
        // Stage protection records as the child is built. No published
        // parent state changes until all the child mappings are ready.
        #[cfg(feature = "venuos-fault-metrics")]
        let parent_prepare_timer = Timer::start();
        let mut parent_mutation = self.prepare_fork_parent_mutation();
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = parent_prepare_timer {
            timer.finish(Stage::CloneParentPrepare, prof_key);
        }
        #[cfg(feature = "venuos-fault-metrics")]
        let new_aspace_timer = Timer::start();
        trace.stage = "mm/try_clone/new_child";
        let new_aspace = Arc::new(Mutex::new(Self::new_with_layout(self.layout)?));
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = new_aspace_timer {
            timer.finish(Stage::CloneNewAspace, prof_key);
        }

        // The caller holds the source AddrSpace lock while this fresh AddrSpace
        // is being populated. The new lock is not published yet, so this is a
        // structured source -> cloned-address-space nesting.
        let mut guard = new_aspace.lock_nested(CLONED_ADDR_SPACE_LOCK_SUBCLASS);
        guard.heap = self.heap;
        guard.coredump_filter = self.coredump_filter;
        guard.executable_data = self.executable_data;
        guard.executable_file = self.executable_file.clone();
        let mut child_memfd_deltas = Vec::new();
        trace.stage = "mm/try_clone/build_vmas";
        let mut child_vmas = ForkVmaBuilder::new(self.vma_root.len())?;
        let mut child_vss_pages = 0u64;

        #[cfg(feature = "venuos-fault-metrics")]
        let vma_loop_timer = Timer::start();
        let child_preparation = (|| -> StarryResult {
            let self_modify = &mut self.pt;
            for entry in self.vma_root.entry_refs() {
                if entry.snapshot().advice_policy.dont_fork() {
                    continue;
                }
                #[cfg(feature = "venuos-fault-metrics")]
                let clone_map_timer = Timer::start();
                trace.vma = entry.start().as_usize();
                trace.stage = "mm/try_clone/clone_map";
                let (new_backend, materialization) =
                    if entry.snapshot().advice_policy.wipe_on_fork() {
                        // Keep the VMA policy, but give the unpublished child an
                        // independent zero-fill source and no parent PTE owners.
                        (
                            entry.operation().fork_zeroed(entry.start())?,
                            PteMaterialization::empty(),
                        )
                    } else {
                        entry.operation().clone_map(
                            entry.range(),
                            entry.rights(),
                            self_modify,
                            &mut guard.pt,
                            &mut parent_mutation,
                        )?
                    };
                #[cfg(feature = "venuos-fault-metrics")]
                if let Some(timer) = clone_map_timer {
                    timer.finish(Stage::CloneVmCloneMap, prof_key);
                }
                // Parent VMAs do not overlap, and the child is built from an
                // empty root. No prior child mapping can be replaced here.
                if let Some(delta) = crate::syscall::memfd_prepare_new_mapping_delta(
                    guard.address_space_id(),
                    entry.rights(),
                    &new_backend,
                ) {
                    child_memfd_deltas.push(delta);
                }

                trace.stage = "mm/try_clone/insert_vma";
                let child_operation = child_vmas.push(entry, new_backend)?;
                #[cfg(feature = "venuos-fault-metrics")]
                let publish_ptes_timer = Timer::start();
                trace.stage = "mm/try_clone/publish_ptes";
                guard.publish_prepared_pte_owners(
                    child_operation,
                    entry.range(),
                    &materialization,
                )?;
                #[cfg(feature = "venuos-fault-metrics")]
                if let Some(timer) = publish_ptes_timer {
                    timer.finish(Stage::CloneVmPublishPtes, prof_key);
                }
                child_vss_pages = child_vss_pages
                    .checked_add((entry.size() / PAGE_SIZE_4K) as u64)
                    .ok_or(StarryError::BadState)?;
            }

            trace.vma = 0;
            trace.stage = "mm/try_clone/swap";
            for (&address, page) in &self.swapped_pages {
                let entry = self
                    .vma_root
                    .lookup_entry(address)
                    .ok_or(StarryError::BadState)?;
                if !entry.snapshot().advice_policy.dont_fork()
                    && !entry.snapshot().advice_policy.wipe_on_fork()
                {
                    guard.swapped_pages.insert(address, page.clone());
                }
            }
            // VM_DONTCOPY areas are absent from the child, so derive both
            // total_vm and hiwater_vm from the root that was actually built.
            guard.vm_stat.seed_clone(child_vss_pages);
            Ok(())
        })();
        // Cleanup walks the child root to unmap each prepared backend.
        // Make the prefix available even if PTE publication failed midway.
        guard.vma_root = Arc::new(child_vmas.finish());
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = vma_loop_timer {
            timer.finish(Stage::CloneVmaLoop, prof_key);
        }

        if let Err(error) = child_preparation {
            if let Err(cleanup_error) = Self::abort_unpublished_clone(&mut guard) {
                warn!(
                    "fork child preparation failed ({error}); unpublished cleanup also failed \
                     ({cleanup_error})"
                );
                return Err(StarryError::BadState);
            }
            return Err(error);
        }

        // Only now may the published parent lose write permission. A failed
        // shootdown leaves the parent mutation receipt pending and the child
        // unreachable; it is never returned with a stale writable parent TLB.
        #[cfg(feature = "venuos-fault-metrics")]
        let parent_mutation_timer = Timer::start();
        trace.stage = "mm/try_clone/parent_cow";
        let parent_apply = if parent_mutation.ptes.is_empty() {
            Ok(())
        } else {
            parent_mutation.mutation.set_pte_delta(PteDelta {
                protected: u32::try_from(parent_mutation.ptes.len()).unwrap_or(u32::MAX),
                ..PteDelta::default()
            });
            self.apply_fork_parent_mutation(parent_mutation)
        };
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = parent_mutation_timer {
            timer.finish(Stage::CloneParentMutation, prof_key);
        }
        if let Err(error) = parent_apply {
            if let Err(cleanup_error) = Self::abort_unpublished_clone(&mut guard) {
                warn!(
                    "fork parent publication failed ({error}); unpublished child cleanup also \
                     failed ({cleanup_error})"
                );
                return Err(StarryError::BadState);
            }
            return Err(error);
        }

        // The child has no CPU activations, but its complete VMA/PTE/RSS/rmap
        // view still receives one auditable mutation receipt before the Arc is
        // handed to the caller.
        if !guard.vma_root.is_empty() {
            #[cfg(feature = "venuos-fault-metrics")]
            let child_commit_timer = Timer::start();
            trace.stage = "mm/try_clone/commit_child";
            let mut child_mutation = guard.prepare_mutation();
            child_mutation.set_vma_delta(VmaDelta {
                inserted: u32::try_from(guard.vma_root.len()).unwrap_or(u32::MAX),
                ..VmaDelta::default()
            });
            child_mutation.set_pte_delta(PteDelta {
                mapped: u32::try_from(guard.mapping_slots.len()).unwrap_or(u32::MAX),
                ..PteDelta::default()
            });
            child_mutation.set_mapping_delta(MappingDelta {
                attached: u32::try_from(guard.mapping_slots.len()).unwrap_or(u32::MAX),
                ..MappingDelta::default()
            });
            child_mutation.set_resident_delta(
                guard
                    .resident_counts_from_all_slots()?
                    .checked_positive_delta()?,
            );
            let commit_result = guard.commit_mutation(child_mutation);
            #[cfg(feature = "venuos-fault-metrics")]
            if let Some(timer) = child_commit_timer {
                timer.finish(Stage::CloneChildCommit, prof_key);
            }
            if let Err(error) = commit_result {
                if let Err(cleanup_error) = Self::abort_unpublished_clone(&mut guard) {
                    warn!(
                        "fork child publication failed ({error}); unpublished cleanup also failed \
                         ({cleanup_error})"
                    );
                    return Err(StarryError::BadState);
                }
                return Err(error);
            }
        }
        crate::syscall::memfd_apply_shared_writable_deltas(&child_memfd_deltas);
        drop(guard);

        Ok(new_aspace)
    }
}

#[cfg(all(test, not(axtest)))]
fn page_fault_completion_updates_only_success_for_test() -> bool {
    use core::cell::Cell;

    let calls = Cell::new(0);
    let observed = Cell::new(VirtAddr::from(0));
    let success = complete_page_fault_with(true, VirtAddr::from(0x4567), |vaddr| {
        calls.set(calls.get() + 1);
        observed.set(vaddr);
    });
    let rejected = complete_page_fault_with(false, VirtAddr::from(0x89ab), |_| {
        calls.set(calls.get() + 1);
    });

    success && !rejected && calls.get() == 1 && observed.get() == VirtAddr::from(0x4567)
}

impl fmt::Debug for AddrSpace {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("AddrSpace")
            .field("id", &self.id)
            .field("layout", &self.layout)
            .field("page_table_root", &self.pt.root_paddr())
            .field("vma_root", &self.vma_root)
            .field("vm_epoch", &self.vm_epoch())
            .finish()
    }
}

impl Drop for AddrSpace {
    fn drop(&mut self) {
        // Destruction is not a recovery context: it cannot report a partial
        // page-table/backend failure and may run while an allocator lock is
        // held.  Normal owners must pass through `RetirePermit::reclaim`,
        // which performs the fallible clear/detach protocol.  A direct drop
        // therefore only records a diagnostic; `PageTable`'s own Drop handles
        // its frame bookkeeping, while any remaining mapping ownership stays
        // visible to the repair/leak detector instead of being half-freed.
        let has_retired_batches = self.pending_retired_mapping_batches() != 0;
        if !self.vma_root.is_empty() || !self.mapping_slots.is_empty() || has_retired_batches {
            warn!(
                "address space {} dropped before retire/reclaim; mappings intentionally retained",
                self.id.get()
            );
            // Do not let `PageTable`'s destructor recursively free
            // intermediate frames while a stale PTE/VMA or resident slot is
            // still observable.  The lifecycle repair path owns any later
            // reclamation decision; this destructor has no fallible return
            // channel and therefore leaks conservatively.
            self.pt.leak();
            if has_retired_batches {
                let batches = core::mem::take(&mut *self.retired_mapping_batches.lock_irqsave());
                for batch in batches {
                    core::mem::forget(batch);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::sync::Arc;
    use core::sync::atomic::AtomicUsize;

    use ax_memory_addr::{PAGE_SIZE_4K, VirtAddr};

    use super::{
        AddressSpaceId, MutationError, MutationGate, TlbRange, VmEpoch,
        prepare_mapping_publication_mutation,
    };

    #[cfg(all(test, not(axtest)))]
    #[test]
    fn page_fault_completion_updates_only_success() {
        assert!(super::page_fault_completion_updates_only_success_for_test());
    }

    #[cfg_attr(axtest, axtest::axtest)]
    #[cfg_attr(not(axtest), test)]
    fn fresh_mapping_publication_has_no_tlb_targets() {
        let gate = MutationGate::new();
        let id = AddressSpaceId::allocate();
        let targets = Arc::new(AtomicUsize::new(0b1110));
        let start = VirtAddr::from(0x20_0000);

        let fresh =
            prepare_mapping_publication_mutation(&gate, id, &targets, start, PAGE_SIZE_4K, false);
        assert_eq!(fresh.receipt().tlb_obligation.targets(), 0);

        let replacement =
            prepare_mapping_publication_mutation(&gate, id, &targets, start, PAGE_SIZE_4K, true);
        assert_eq!(replacement.receipt().tlb_obligation.targets(), 0b1110);
    }

    #[cfg_attr(axtest, axtest::axtest)]
    #[cfg_attr(not(axtest), test)]
    fn fresh_mapping_cannot_reuse_range_with_pending_shootdown() {
        let gate = MutationGate::new();
        let id = AddressSpaceId::allocate();
        let targets = Arc::new(AtomicUsize::new(0b1));
        let start = VirtAddr::from(0x20_0000);
        let mut unmap = gate.begin(id, 0b1);
        unmap.add_tlb_range(TlbRange::new(start, PAGE_SIZE_4K).unwrap());
        assert_eq!(gate.commit(unmap).unwrap_err(), MutationError::TlbPending);

        let nonoverlapping = prepare_mapping_publication_mutation(
            &gate,
            id,
            &targets,
            start + PAGE_SIZE_4K * 2,
            PAGE_SIZE_4K,
            false,
        );
        gate.validate_publish_preconditions(&nonoverlapping)
            .unwrap();
        gate.commit(nonoverlapping).unwrap();

        let fresh =
            prepare_mapping_publication_mutation(&gate, id, &targets, start, PAGE_SIZE_4K, false);
        assert_eq!(
            gate.validate_publish_preconditions(&fresh),
            Err(MutationError::PendingTlbOverlap)
        );
        assert_eq!(
            gate.commit(fresh).unwrap_err(),
            MutationError::PendingTlbOverlap
        );
        assert_eq!(gate.current_epoch(), VmEpoch::new(2));

        gate.acknowledge(id, VmEpoch::new(1), 0).unwrap().unwrap();
        let retry =
            prepare_mapping_publication_mutation(&gate, id, &targets, start, PAGE_SIZE_4K, false);
        gate.validate_publish_preconditions(&retry).unwrap();
        gate.commit(retry).unwrap();
    }

    #[cfg_attr(axtest, axtest::axtest)]
    #[cfg_attr(not(axtest), test)]
    fn pending_full_flush_blocks_every_fresh_mapping_range() {
        let gate = MutationGate::new();
        let id = AddressSpaceId::allocate();
        let targets = Arc::new(AtomicUsize::new(0b1));
        assert_eq!(
            gate.commit(gate.begin(id, 0b1)).unwrap_err(),
            MutationError::TlbPending
        );

        let fresh = prepare_mapping_publication_mutation(
            &gate,
            id,
            &targets,
            VirtAddr::from(0x40_0000),
            PAGE_SIZE_4K,
            false,
        );
        assert_eq!(
            gate.commit(fresh).unwrap_err(),
            MutationError::PendingTlbOverlap
        );
        assert_eq!(gate.current_epoch(), VmEpoch::new(1));
    }

    #[cfg(axtest)]
    fn refault_waits_for_discard_shootdown(full_flush: bool) {
        use ax_runtime::hal::trap::PageFaultFlags;

        use super::{AddrSpace, FaultResult, MappingFlags, MappingOperation, PagingError};

        let start = VirtAddr::from(0x7200_0000);
        let mut aspace = AddrSpace::new_empty(start, PAGE_SIZE_4K).unwrap();
        let flags = MappingFlags::READ | MappingFlags::WRITE | MappingFlags::USER;
        aspace
            .map(
                start,
                PAGE_SIZE_4K,
                flags,
                true,
                MappingOperation::new_alloc(start, PAGE_SIZE_4K, "[discard-refault]"),
            )
            .unwrap();
        aspace.discard_range(start, PAGE_SIZE_4K).unwrap();
        // Deterministically retain an unacknowledged discard obligation. The
        // page table is real, but no hardware CPU uses this test-only MM.
        let mut discard = aspace.mutation_gate.begin(aspace.id, 1);
        if !full_flush {
            discard.add_tlb_range(TlbRange::new(start, PAGE_SIZE_4K).unwrap());
        }
        assert_eq!(
            aspace.mutation_gate.commit(discard).unwrap_err(),
            MutationError::TlbPending
        );
        let epoch = aspace.vm_epoch();
        let plan = aspace
            .plan_page_fault(
                start,
                PageFaultFlags::READ | PageFaultFlags::USER,
                Default::default(),
            )
            .ok()
            .unwrap();
        let prepared = AddrSpace::prepare_page_fault(plan).ok().unwrap();
        let mut attempt = prepared.into_apply_attempt();
        let outcome = aspace.apply_prepared_page_fault(&mut attempt);
        let unpublished = matches!(aspace.pt.query(start), Err(PagingError::NotMapped))
            && aspace.vm_epoch() == epoch
            && aspace.mapping_slots.is_empty()
            && attempt.prepared.is_some()
            && !aspace.mutation_gate.needs_repair();
        drop(outcome);
        if attempt.prepared.is_some() {
            attempt.cancel().unwrap();
        }
        aspace
            .mutation_gate
            .acknowledge(aspace.id, epoch, 0)
            .unwrap()
            .unwrap();
        let retry =
            aspace.handle_page_fault_result(start, PageFaultFlags::READ | PageFaultFlags::USER);
        let recovered = matches!(retry, FaultResult::Handled) && aspace.pt.query(start).is_ok();
        aspace.reset_uninstalled_for_loader().unwrap();
        assert!(
            unpublished,
            "refault must leave the PTE, epoch and owner graph untouched until discard is \
             acknowledged"
        );
        assert!(
            recovered,
            "acknowledged discard must allow refault to make progress"
        );
    }

    #[cfg(axtest)]
    #[axtest::axtest]
    fn refault_waits_for_pending_discard_range() {
        refault_waits_for_discard_shootdown(false);
    }

    #[cfg(axtest)]
    #[axtest::axtest]
    fn refault_waits_for_pending_discard_full_flush() {
        refault_waits_for_discard_shootdown(true);
    }

    #[cfg(axtest)]
    #[axtest::axtest]
    fn page_table_reclaim_waits_for_last_tlb_acknowledgement() {
        use ax_memory_addr::PhysAddr;

        use super::{AddrSpace, MappingFlags, RetiredMappingOwners};

        let start = VirtAddr::from(0x7300_0000);
        let mut aspace = AddrSpace::new_empty(start, PAGE_SIZE_4K).unwrap();
        aspace
            .pt
            .map_page(
                start,
                PhysAddr::from(0x1000_0000),
                PAGE_SIZE_4K,
                MappingFlags::READ | MappingFlags::USER,
            )
            .unwrap();
        let (_, _, _, deferred) = aspace.pt.unmap_page_deferred(start).unwrap();
        assert!(!deferred.is_empty());

        let epoch = VmEpoch::new(1);
        let mut owners = RetiredMappingOwners::default();
        owners.page_tables.try_reserve(1).unwrap();
        owners.page_tables.push(deferred);
        aspace.park_retired_mapping_owners(epoch, owners);

        let mut mutation = aspace.mutation_gate.begin(aspace.id, 0b11);
        mutation.add_tlb_range(TlbRange::new(start, PAGE_SIZE_4K).unwrap());
        assert!(matches!(
            aspace.mutation_gate.commit(mutation),
            Err(MutationError::TlbPending)
        ));
        assert_eq!(aspace.pending_retired_page_table_reclaims(), 1);

        assert!(
            aspace
                .acknowledge_tlb(aspace.id, epoch, 0)
                .unwrap()
                .is_empty()
        );
        assert_eq!(aspace.pending_retired_page_table_reclaims(), 1);

        assert!(
            aspace
                .acknowledge_tlb(aspace.id, epoch, 1)
                .unwrap()
                .is_empty()
        );
        assert_eq!(aspace.pending_retired_page_table_reclaims(), 0);
    }
}
