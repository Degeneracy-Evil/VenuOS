//! Bounded diagnostic histograms for syscall/startup and page-fault stages plus
//! lock call sites.
#![no_std]

extern crate alloc;

pub mod around;
mod cache;
pub mod handoff;
mod holders;

use alloc::string::String;
use core::{
    fmt::Write,
    ops::DerefMut,
    sync::atomic::{AtomicU64, Ordering},
};

use ax_lazyinit::LazyInit;
use ax_sync::RawSpinLock;
pub use cache::{CacheGuard, CachePublication};
use holders::{HoldTable, Holds};

const SHARDS: usize = 32;
const FILES_PER_SHARD: usize = 8;
const BUCKETS: usize = 32;

static CLOCK: LazyInit<fn() -> u64> = LazyInit::new();
static ACTIVE: AtomicU64 = AtomicU64::new(0);
static DEADLINE: AtomicU64 = AtomicU64::new(0);
static DATA: [RawSpinLock<Shard>; SHARDS] = [const { RawSpinLock::new(Shard::new()) }; SHARDS];

#[derive(Clone, Copy)]
#[repr(usize)]
pub enum Stage {
    MmPlanWait,
    MmPlanHold,
    MmApplyWait,
    MmApplyHold,
    CachePublishWait,
    CachePublishHold,
    PrepareAnonymousMissing,
    PrepareAnonymousMapped,
    PrepareFileMissing,
    PrepareFileMapped,
    PrepareSwap,
    PrepareOtherMissing,
    PrepareOtherMapped,
    FaultHandled,
    FaultRetry,
    FaultFailed,
    LocalTlb,
    RemoteTlb,
    PiSlowPaired,
    PiSlowUnpaired,
    PiBeforeHandoff,
    PiHandoffToClaim,
    PiClaimToReturn,
    PiDeliverySplit,
    PiDeliveryUnsplit,
    PiReleaseToWake,
    PiWakeToRunnable,
    PiRunnableToOnCpu,
    PiOnCpuToClaim,
    PiDispatchSplit,
    PiDispatchUnsplit,
    PiRunnableToSelected,
    PiSelectedToOnCpu,
    PiSelectionSplit,
    PiSelectionUnsplit,
    PiRunnableToScheduler,
    PiSchedulerToSelected,
    PiSelectionOtherCpu,
    PiSelectionMissingEntry,
    PiSelectionOutOfOrder,
    PiOtherCpuBalanceSplit,
    PiOtherCpuBalanceUnsplit,
    PiRunnableToBalanceSend,
    PiBalanceSendToSelected,
    SysClone,
    CloneIdsNs,
    CloneProcess,
    CloneAspace,
    CloneTask,
    ClonePublish,
    CloneVforkWait,
    SysExecve,
    ExecArgs,
    ExecLoad,
    ExecInstall,
    ExecTeardown,
    ExecCommit,
    SysWait4,
    SysExit,
    CloneAspaceShare,
    CloneAspaceTryClone,
    CloneAspaceCopyKernel,
    CloneVmaLoop,
    CloneVmCloneMap,
    CloneVmPublishPtes,
    CloneParentPrepare,
    CloneNewAspace,
    CloneParentMutation,
    CloneChildCommit,
    CloneFdFs,
    CloneThreadNew,
    CloneThreadPrepare,
    ClonePublishCgroup,
    ClonePublishTopology,
    ClonePublishActivate,
    ExecNewAspace,
    ExecLoadApp,
    ExecElfLoad,
    ExecMapElf,
    ExecStack,
    FaultAroundPrepare,
    FaultAroundApply,
    FaultAroundFinish,
    FaultAroundLeaf,
    FaultPrepareMaterialization,
    FaultPrepareDeposit,
    FaultApplyPrepareMutation,
    FaultApplyPte,
    FaultApplyOwnerPublish,
    FaultApplyCommit,
    ClonePrepareUserThread,
    CloneStageTask,
    CloneFdTable,
    CloneFsContext,
    FaultAroundPlan,
    FaultAroundSlot,
}

const STAGES: &[(Stage, &str)] = &[
    (Stage::MmPlanWait, "mm_plan_wait"),
    (Stage::MmPlanHold, "mm_plan_hold"),
    (Stage::MmApplyWait, "mm_apply_wait"),
    (Stage::MmApplyHold, "mm_apply_hold"),
    (Stage::CachePublishWait, "cache_publish_wait"),
    (Stage::CachePublishHold, "cache_publish_hold"),
    (Stage::PrepareAnonymousMissing, "prepare_anon_missing"),
    (Stage::PrepareAnonymousMapped, "prepare_anon_mapped"),
    (Stage::PrepareFileMissing, "prepare_file_missing"),
    (Stage::PrepareFileMapped, "prepare_file_mapped"),
    (Stage::PrepareSwap, "prepare_swap"),
    (Stage::PrepareOtherMissing, "prepare_other_missing"),
    (Stage::PrepareOtherMapped, "prepare_other_mapped"),
    (Stage::FaultHandled, "fault_handled"),
    (Stage::FaultRetry, "fault_retry"),
    (Stage::FaultFailed, "fault_failed"),
    (Stage::LocalTlb, "local_tlb"),
    (Stage::RemoteTlb, "remote_tlb"),
    (Stage::PiSlowPaired, "pi_slow_paired"),
    (Stage::PiSlowUnpaired, "pi_slow_unpaired"),
    (Stage::PiBeforeHandoff, "pi_before_handoff"),
    (Stage::PiHandoffToClaim, "pi_handoff_to_claim"),
    (Stage::PiClaimToReturn, "pi_claim_to_return"),
    (Stage::PiDeliverySplit, "pi_delivery_split"),
    (Stage::PiDeliveryUnsplit, "pi_delivery_unsplit"),
    (Stage::PiReleaseToWake, "pi_release_to_wake"),
    (Stage::PiWakeToRunnable, "pi_wake_to_runnable"),
    (Stage::PiRunnableToOnCpu, "pi_runnable_to_on_cpu"),
    (Stage::PiOnCpuToClaim, "pi_on_cpu_to_claim"),
    (Stage::PiDispatchSplit, "pi_dispatch_split"),
    (Stage::PiDispatchUnsplit, "pi_dispatch_unsplit"),
    (Stage::PiRunnableToSelected, "pi_runnable_to_selected"),
    (Stage::PiSelectedToOnCpu, "pi_selected_to_on_cpu"),
    (Stage::PiSelectionSplit, "pi_selection_split"),
    (Stage::PiSelectionUnsplit, "pi_selection_unsplit"),
    (Stage::PiRunnableToScheduler, "pi_runnable_to_scheduler"),
    (Stage::PiSchedulerToSelected, "pi_scheduler_to_selected"),
    (Stage::PiSelectionOtherCpu, "pi_selection_other_cpu"),
    (Stage::PiSelectionMissingEntry, "pi_selection_missing_entry"),
    (Stage::PiSelectionOutOfOrder, "pi_selection_out_of_order"),
    (Stage::PiOtherCpuBalanceSplit, "pi_other_cpu_balance_split"),
    (
        Stage::PiOtherCpuBalanceUnsplit,
        "pi_other_cpu_balance_unsplit",
    ),
    (
        Stage::PiRunnableToBalanceSend,
        "pi_runnable_to_balance_send",
    ),
    (
        Stage::PiBalanceSendToSelected,
        "pi_balance_send_to_selected",
    ),
    (Stage::SysClone, "sys_clone"),
    (Stage::CloneIdsNs, "clone_ids_ns"),
    (Stage::CloneProcess, "clone_process"),
    (Stage::CloneAspace, "clone_aspace"),
    (Stage::CloneTask, "clone_task"),
    (Stage::ClonePublish, "clone_publish"),
    (Stage::CloneVforkWait, "clone_vfork_wait"),
    (Stage::SysExecve, "sys_execve"),
    (Stage::ExecArgs, "exec_args"),
    (Stage::ExecLoad, "exec_load"),
    (Stage::ExecInstall, "exec_install"),
    (Stage::ExecTeardown, "exec_teardown"),
    (Stage::ExecCommit, "exec_commit"),
    (Stage::SysWait4, "sys_wait4"),
    (Stage::SysExit, "sys_exit"),
    (Stage::CloneAspaceShare, "clone_aspace_share"),
    (Stage::CloneAspaceTryClone, "clone_aspace_try_clone"),
    (Stage::CloneAspaceCopyKernel, "clone_aspace_copy_kernel"),
    (Stage::CloneVmaLoop, "clone_vma_loop"),
    (Stage::CloneVmCloneMap, "clone_vm_clone_map"),
    (Stage::CloneVmPublishPtes, "clone_vm_publish_ptes"),
    (Stage::CloneParentPrepare, "clone_parent_prepare"),
    (Stage::CloneNewAspace, "clone_new_aspace"),
    (Stage::CloneParentMutation, "clone_parent_mutation"),
    (Stage::CloneChildCommit, "clone_child_commit"),
    (Stage::CloneFdFs, "clone_fd_fs"),
    (Stage::CloneThreadNew, "clone_thread_new"),
    (Stage::CloneThreadPrepare, "clone_thread_prepare"),
    (Stage::ClonePublishCgroup, "clone_publish_cgroup"),
    (Stage::ClonePublishTopology, "clone_publish_topology"),
    (Stage::ClonePublishActivate, "clone_publish_activate"),
    (Stage::ExecNewAspace, "exec_new_aspace"),
    (Stage::ExecLoadApp, "exec_load_app"),
    (Stage::ExecElfLoad, "exec_elf_load"),
    (Stage::ExecMapElf, "exec_map_elf"),
    (Stage::ExecStack, "exec_stack"),
    (Stage::FaultAroundPrepare, "fault_around_prepare"),
    (Stage::FaultAroundApply, "fault_around_apply"),
    (Stage::FaultAroundFinish, "fault_around_finish"),
    (Stage::FaultAroundLeaf, "fault_around_leaf"),
    (
        Stage::FaultPrepareMaterialization,
        "fault_prepare_materialization",
    ),
    (Stage::FaultPrepareDeposit, "fault_prepare_deposit"),
    (
        Stage::FaultApplyPrepareMutation,
        "fault_apply_prepare_mutation",
    ),
    (Stage::FaultApplyPte, "fault_apply_pte"),
    (Stage::FaultApplyOwnerPublish, "fault_apply_owner_publish"),
    (Stage::FaultApplyCommit, "fault_apply_commit"),
    (Stage::ClonePrepareUserThread, "clone_prepare_user_thread"),
    (Stage::CloneStageTask, "clone_stage_task"),
    (Stage::CloneFdTable, "clone_fd_table"),
    (Stage::CloneFsContext, "clone_fs_context"),
    (Stage::FaultAroundPlan, "fault_around_plan"),
    (Stage::FaultAroundSlot, "fault_around_slot"),
];

#[derive(Clone, Copy)]
pub enum LockSite {
    MmPlan,
    MmApply,
}

impl LockSite {
    fn stages(self) -> (Stage, Stage) {
        match self {
            Self::MmPlan => (Stage::MmPlanWait, Stage::MmPlanHold),
            Self::MmApply => (Stage::MmApplyWait, Stage::MmApplyHold),
        }
    }
}

#[derive(Clone, Copy)]
struct Histogram {
    buckets: [u64; BUCKETS],
    total_ns: u64,
    max_ns: u64,
}

impl Histogram {
    const EMPTY: Self = Self {
        buckets: [0; BUCKETS],
        total_ns: 0,
        max_ns: 0,
    };

    fn record(&mut self, ns: u64) {
        let bucket = (ns.max(1).ilog2() as usize).min(BUCKETS - 1);
        self.buckets[bucket] += 1;
        self.total_ns += ns;
        self.max_ns = self.max_ns.max(ns);
    }

    fn merge(&mut self, other: Self) {
        for (dst, src) in self.buckets.iter_mut().zip(other.buckets) {
            *dst += src;
        }
        self.total_ns += other.total_ns;
        self.max_ns = self.max_ns.max(other.max_ns);
    }
}

#[derive(Clone, Copy, Default)]
struct FileIdentity {
    id: u64,
    publication: CachePublication,
}

#[derive(Clone, Copy, Default)]
struct FileTotals {
    identity: FileIdentity,
    calls: u64,
    wait_ns: u64,
    hold_ns: u64,
}

impl FileTotals {
    const EMPTY: Self = Self {
        identity: FileIdentity {
            id: 0,
            publication: CachePublication {
                device: 0,
                inode: 0,
            },
        },
        calls: 0,
        wait_ns: 0,
        hold_ns: 0,
    };

    fn record(&mut self, wait_ns: u64, hold_ns: u64) {
        self.calls += 1;
        self.wait_ns += wait_ns;
        self.hold_ns += hold_ns;
    }
}

struct Shard {
    stages: [Histogram; STAGES.len()],
    balance: handoff::BalanceStats,
    files: [FileTotals; FILES_PER_SHARD],
    untracked_files: FileTotals,
    holders: HoldTable,
}

impl Shard {
    const fn new() -> Self {
        Self {
            stages: [Histogram::EMPTY; STAGES.len()],
            balance: handoff::BalanceStats::EMPTY,
            files: [FileTotals::EMPTY; FILES_PER_SHARD],
            untracked_files: FileTotals::EMPTY,
            holders: HoldTable::new(),
        }
    }

    fn record_file(&mut self, identity: FileIdentity, wait_ns: u64, hold_ns: u64) {
        let index = self
            .files
            .iter()
            .position(|file| file.identity.id == identity.id)
            .or_else(|| self.files.iter().position(|file| file.identity.id == 0));
        if let Some(index) = index {
            self.files[index].identity = identity;
            self.files[index].record(wait_ns, hold_ns);
        } else {
            self.untracked_files.record(wait_ns, hold_ns);
        }
    }
}

/// A diagnostic interval starts and ends in one active window.
pub struct Timer {
    generation: u64,
    start_ns: u64,
    clock: fn() -> u64,
}

impl Timer {
    pub fn start() -> Option<Self> {
        let generation = ACTIVE.load(Ordering::Acquire);
        if generation == 0 {
            return None;
        }
        let clock = *CLOCK.get()?;
        let start_ns = clock();
        (start_ns < DEADLINE.load(Ordering::Relaxed)).then_some(Self {
            generation,
            start_ns,
            clock,
        })
    }

    pub fn finish(self, stage: Stage, key: u64) {
        let end_ns = (self.clock)();
        self.record(key, end_ns, |shard| {
            shard.stages[stage as usize].record(end_ns.saturating_sub(self.start_ns));
        });
    }

    fn record(&self, key: u64, end_ns: u64, write: impl FnOnce(&mut Shard)) {
        let mut shard = DATA[key as usize % SHARDS].lock_irqsave();
        if ACTIVE.load(Ordering::Acquire) == self.generation
            && end_ns <= DEADLINE.load(Ordering::Relaxed)
        {
            write(&mut shard);
        }
    }
}

/// Measures acquisition and the interval up to releasing the guard.
/// The callback runs under the original guard. Aggregation follows its release.
/// Use the MM identity as the aggregation key.
#[inline]
pub fn measure_lock<G: DerefMut, R>(
    site: LockSite,
    key: u64,
    acquire: impl FnOnce() -> G,
    work: impl FnOnce(&mut G::Target) -> R,
) -> R {
    let Some(timer) = Timer::start() else {
        return work(&mut acquire());
    };
    let mut guard = acquire();
    let acquired_ns = (timer.clock)();
    let result = work(&mut guard);
    let end_ns = (timer.clock)();
    drop(guard);
    let wait_ns = acquired_ns.saturating_sub(timer.start_ns);
    let hold_ns = end_ns.saturating_sub(acquired_ns);
    let (wait, hold) = site.stages();
    timer.record(key, end_ns, |shard| {
        shard.stages[wait as usize].record(wait_ns);
        shard.stages[hold as usize].record(hold_ns);
    });
    result
}

/// Owned by the kernel control endpoint under its sleepable mutex.
pub struct Window {
    generation: u64,
    begin_ns: u64,
    deadline_ns: u64,
}

impl Window {
    pub const fn new() -> Self {
        Self {
            generation: 0,
            begin_ns: 0,
            deadline_ns: 0,
        }
    }

    /// Opens one window up to 60 seconds long. An expired unread window may be replaced.
    pub fn start(&mut self, seconds: u64, device: u64, inode: u64, clock: fn() -> u64) -> bool {
        if !(1..=60).contains(&seconds) || clock() < self.deadline_ns {
            return false;
        }
        let Some(generation) = self.generation.checked_add(1) else {
            return false;
        };
        CLOCK.call_once(|| clock);
        ACTIVE.store(0, Ordering::Release);
        for shard in &DATA {
            *shard.lock_irqsave() = Shard::new();
        }
        handoff::reset(device, inode);
        around::reset();
        self.generation = generation;
        self.begin_ns = clock();
        self.deadline_ns = self.begin_ns.saturating_add(seconds * 1_000_000_000);
        DEADLINE.store(self.deadline_ns, Ordering::Relaxed);
        ACTIVE.store(generation, Ordering::Release);
        true
    }

    /// Returns an immutable report after expiry. A live window is not disturbed.
    pub fn report(&self, clock: fn() -> u64) -> Option<String> {
        if self.generation == 0 || clock() < self.deadline_ns {
            return None;
        }
        ACTIVE.store(0, Ordering::Release);
        let mut text = alloc::format!(
            "window 9 {} {} {}\n",
            self.generation,
            self.begin_ns,
            self.deadline_ns
        );
        let (device, inode, bound) = handoff::target();
        writeln!(text, "pi_target {device} {inode} {}", u8::from(bound)).unwrap();
        for (stage, name) in STAGES {
            let mut total = Histogram::EMPTY;
            for shard in &DATA {
                total.merge(shard.lock_irqsave().stages[*stage as usize]);
            }
            write!(text, "hist {name} {} {}", total.total_ns, total.max_ns).unwrap();
            for count in total.buckets {
                write!(text, " {count}").unwrap();
            }
            text.push('\n');
        }
        handoff::write_balance_rows(&mut text);
        around::write_rows(&mut text);
        let mut other = FileTotals::EMPTY;
        for shard in &DATA {
            let (files, untracked) = {
                let shard = shard.lock_irqsave();
                (shard.files, shard.untracked_files)
            };
            for file in files.into_iter().filter(|file| file.calls != 0) {
                writeln!(
                    text,
                    "file {} {} {} {} {} {}",
                    file.identity.id,
                    file.calls,
                    file.wait_ns,
                    file.hold_ns,
                    file.identity.publication.device,
                    file.identity.publication.inode
                )
                .unwrap();
            }
            other.calls += untracked.calls;
            other.wait_ns += untracked.wait_ns;
            other.hold_ns += untracked.hold_ns;
        }
        writeln!(
            text,
            "untracked {} {} {}",
            other.calls, other.wait_ns, other.hold_ns
        )
        .unwrap();
        let mut overflow = Holds::default();
        for shard in &DATA {
            let (rows, overflow_row) = {
                let shard = shard.lock_irqsave();
                (shard.holders.rows(), shard.holders.overflow)
            };
            overflow.merge(overflow_row);
            for row in rows.into_iter().flatten() {
                row.write_to(&mut text);
            }
        }
        writeln!(
            text,
            "hold_overflow {} {} {} {}",
            overflow.calls, overflow.total_ns, overflow.max_ns, overflow.over_1ms
        )
        .unwrap();
        Some(text)
    }
}

impl Default for Window {
    fn default() -> Self {
        Self::new()
    }
}
