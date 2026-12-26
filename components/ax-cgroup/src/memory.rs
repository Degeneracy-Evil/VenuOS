//! Physical allocation accounting. A charge follows the allocation, including
//! through migration, page-table splits, and removal of its original directory.

use alloc::{format, string::String, sync::Arc};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::{CgroupError, CgroupResult};

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Avoid looking up a task on systems that have never enabled memory control.
pub fn memory_active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

pub(crate) fn activate() {
    ACTIVE.store(true, Ordering::Release);
}

#[derive(Clone, Copy)]
pub enum MemoryKind {
    Anon,
    File,
    Shmem,
}

/// The protected part of a child is bounded by its actual usage. Track the
/// sum at the parent without retaining a list of live (or detached) children.
#[derive(Default)]
struct Protection {
    setting: AtomicU64,
    protected: AtomicU64,
    children: AtomicU64,
}

#[derive(Clone, Copy)]
pub enum MemoryLimit {
    Max,
    Min,
    Low,
    SwapMax,
}

/// Separate from CgroupNode so retained cache pages keep just the accounting
/// chain alive. There are no links back to a directory or process.
pub struct MemoryAccount {
    parent: Option<Arc<Self>>,
    current: AtomicU64,
    peak: AtomicU64,
    maximum: AtomicU64,
    swap_max: AtomicU64,
    swap_current: AtomicU64,
    minimum: Protection,
    low: Protection,
    low_events: AtomicU64,
    reclaim_cursor: AtomicUsize,
    reclaim_id: u64,
    last_low_owner: AtomicU64,
    anon: AtomicU64,
    file: AtomicU64,
    shmem: AtomicU64,
    max_events: AtomicU64,
    oom: AtomicU64,
    oom_kill: AtomicU64,
    victim_until: AtomicU64,
}

/// Serializes victim selection at the limiting ancestor until the victim's
/// address space releases its charges. Expiry permits progress if another
/// process shares the MM or a dying task cannot reach exit.
#[must_use]
pub struct OomVictim {
    account: Arc<MemoryAccount>,
    until: u64,
}

impl Drop for OomVictim {
    fn drop(&mut self) {
        // A late teardown must never clear a newer selection.
        let _ = self.account.victim_until.compare_exchange(
            self.until,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

/// Single, non-clonable charge owned by a physical allocation.
#[must_use]
pub struct MemoryCharge {
    owner: Arc<MemoryAccount>,
    bytes: u64,
    kind: MemoryKind,
}

impl MemoryAccount {
    pub(crate) fn new(parent: Option<Arc<Self>>) -> Arc<Self> {
        Arc::new(Self {
            parent,
            current: AtomicU64::new(0),
            peak: AtomicU64::new(0),
            maximum: AtomicU64::new(u64::MAX),
            swap_max: AtomicU64::new(u64::MAX),
            swap_current: AtomicU64::new(0),
            minimum: Protection::default(),
            low: Protection::default(),
            low_events: AtomicU64::new(0),
            reclaim_cursor: AtomicUsize::new(0),
            reclaim_id: NEXT_OWNER.fetch_add(1, Ordering::Relaxed),
            last_low_owner: AtomicU64::new(0),
            anon: AtomicU64::new(0),
            file: AtomicU64::new(0),
            shmem: AtomicU64::new(0),
            max_events: AtomicU64::new(0),
            oom: AtomicU64::new(0),
            oom_kill: AtomicU64::new(0),
            victim_until: AtomicU64::new(0),
        })
    }

    // There are no controller files or limits at the hierarchy root.
    fn path(&self) -> impl Iterator<Item = &Self> {
        core::iter::successors(Some(self), |node| node.parent.as_deref())
            .take_while(|node| node.parent.is_some())
    }

    /// Reserve every level before publishing statistics. Return the limiting
    /// account on failure, rolling back all earlier reservations.
    pub fn charge(
        self: &Arc<Self>,
        bytes: usize,
        kind: MemoryKind,
    ) -> Result<MemoryCharge, Arc<Self>> {
        let bytes = bytes as u64;
        let mut next = self;
        while let Some(parent) = &next.parent {
            let reserved = next
                .current
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                    old.checked_add(bytes)
                        .filter(|new| *new <= next.maximum.load(Ordering::Acquire))
                });
            if reserved.is_err() {
                for node in self
                    .path()
                    .take_while(|node| !core::ptr::eq(*node, next.as_ref()))
                {
                    node.current.fetch_sub(bytes, Ordering::AcqRel);
                    node.refresh_protection();
                }
                for node in next.path() {
                    node.max_events.fetch_add(1, Ordering::Relaxed);
                }
                return Err(next.clone());
            }
            next = parent;
        }
        for node in self.path() {
            node.peak
                .fetch_max(node.current.load(Ordering::Acquire), Ordering::Relaxed);
            node.counter(kind).fetch_add(bytes, Ordering::Relaxed);
            node.refresh_protection();
        }
        Ok(MemoryCharge {
            owner: self.clone(),
            bytes,
            kind,
        })
    }

    fn counter(&self, kind: MemoryKind) -> &AtomicU64 {
        match kind {
            MemoryKind::Anon => &self.anon,
            MemoryKind::File => &self.file,
            MemoryKind::Shmem => &self.shmem,
        }
    }

    /// Claim one victim for this limit. The normal release is MM teardown,
    /// with a one-second upper bound on waiting for an unresponsive victim.
    pub fn try_select_victim(self: &Arc<Self>, now_ns: u64) -> Option<OomVictim> {
        let until = now_ns.checked_add(1_000_000_000)?;
        self.victim_until
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                (old <= now_ns).then_some(until)
            })
            .ok()?;
        Some(OomVictim {
            account: self.clone(),
            until,
        })
    }

    /// Count only fatal demand faults, never speculative or syscall failures.
    pub fn record_oom_kill(&self) {
        for node in self.path() {
            node.oom.fetch_add(1, Ordering::Relaxed);
            node.oom_kill.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Resume a pressure scan after the last contributing file. This avoids
    /// sacrificing just the first sibling when pressure reaches memory.low.
    pub fn reclaim_cursor(&self) -> &AtomicUsize {
        &self.reclaim_cursor
    }

    /// File order alone cannot rotate between owners of the same inode.
    pub fn previous_low_owner(&self) -> u64 {
        self.last_low_owner.load(Ordering::Relaxed)
    }

    pub fn has_file_pages(&self) -> bool {
        self.file.load(Ordering::Acquire) != 0
    }

    pub fn current(&self) -> u64 {
        self.current.load(Ordering::Acquire)
    }

    /// A failed charge can become admissible while a fault handler drops
    /// its MM pin or waits for reclaim. This is only a retry hint: a new
    /// fault must still atomically reserve its entire path.
    pub fn has_headroom(&self, bytes: usize) -> bool {
        self.current()
            .checked_add(bytes as u64)
            .is_some_and(|total| total <= self.maximum.load(Ordering::Acquire))
    }

    /// Logical bytes held by nonresident swap entries in this subtree.
    pub fn swap_current(&self) -> u64 {
        self.swap_current.load(Ordering::Acquire)
    }

    pub fn peak(&self) -> u64 {
        self.peak.load(Ordering::Acquire)
    }

    pub fn max_text(&self) -> String {
        self.limit_text(MemoryLimit::Max)
    }

    fn limit(&self, limit: MemoryLimit) -> &AtomicU64 {
        match limit {
            MemoryLimit::Min => &self.minimum.setting,
            MemoryLimit::Low => &self.low.setting,
            MemoryLimit::Max => &self.maximum,
            MemoryLimit::SwapMax => &self.swap_max,
        }
    }

    fn refresh_protection(&self) {
        let Some(parent) = self.parent.as_deref() else {
            return;
        };
        for (local, upstream) in [(&self.minimum, &parent.minimum), (&self.low, &parent.low)] {
            loop {
                let old = local.protected.load(Ordering::Acquire);
                let new = local.setting.load(Ordering::Acquire).min(self.current());
                if old == new {
                    break;
                }
                if local
                    .protected
                    .compare_exchange_weak(old, new, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    upstream
                        .children
                        .fetch_add(new.wrapping_sub(old), Ordering::AcqRel);
                    break;
                }
            }
        }
    }

    pub fn limit_text(&self, limit: MemoryLimit) -> String {
        match self.limit(limit).load(Ordering::Acquire) {
            u64::MAX => String::from("max\n"),
            bytes => format!("{bytes}\n"),
        }
    }

    pub fn set_max(&self, input: &str) -> CgroupResult<()> {
        self.set_limit(MemoryLimit::Max, input)
    }

    pub fn set_limit(&self, limit: MemoryLimit, input: &str) -> CgroupResult<()> {
        let bytes = match input.trim() {
            "max" => u64::MAX,
            value => {
                let (number, shift) = match value.as_bytes().last().map(u8::to_ascii_lowercase) {
                    Some(b'k') => (&value[..value.len() - 1], 10),
                    Some(b'm') => (&value[..value.len() - 1], 20),
                    Some(b'g') => (&value[..value.len() - 1], 30),
                    Some(b't') => (&value[..value.len() - 1], 40),
                    _ => (value, 0),
                };
                number
                    .parse::<u64>()
                    .ok()
                    .and_then(|n| n.checked_mul(1u64 << shift))
                    .and_then(|n| n.checked_add(4095))
                    .ok_or(CgroupError::InvalidInput)?
                    & !4095
            }
        };
        self.limit(limit).store(bytes, Ordering::Release);
        self.refresh_protection();
        Ok(())
    }

    pub fn stat_text(&self) -> String {
        let anon = self.anon.load(Ordering::Acquire);
        let shmem = self.shmem.load(Ordering::Acquire);
        let file = self.file.load(Ordering::Acquire) + shmem;
        format!("anon {anon}\nfile {file}\nshmem {shmem}\n")
    }

    pub fn events_text(&self) -> String {
        let max = self.max_events.load(Ordering::Acquire);
        let oom = self.oom.load(Ordering::Acquire);
        let killed = self.oom_kill.load(Ordering::Acquire);
        let low = self.low_events.load(Ordering::Acquire);
        format!("low {low}\nhigh 0\nmax {max}\noom {oom}\noom_kill {killed}\n")
    }
}

/// One reservation per stored page, shared with the swap entry across fork.
/// This is independent of the resident charge released at eviction.
#[must_use]
pub struct SwapCharge {
    owner: Arc<MemoryAccount>,
    bytes: u64,
}

impl Drop for SwapCharge {
    fn drop(&mut self) {
        for node in self.owner.path() {
            node.swap_current.fetch_sub(self.bytes, Ordering::AcqRel);
        }
    }
}

impl MemoryCharge {
    /// Reserve before write protection. Roll back descendants on failure
    /// and leave existing entries charged if a limit was lowered.
    pub fn reserve_swap(&self) -> Option<SwapCharge> {
        if !matches!(self.kind, MemoryKind::Anon) {
            return None;
        }
        for node in self.owner.path() {
            let reserved =
                node.swap_current
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                        old.checked_add(self.bytes)
                            .filter(|new| *new <= node.swap_max.load(Ordering::Acquire))
                    });
            if reserved.is_err() {
                for child in self
                    .owner
                    .path()
                    .take_while(|child| !core::ptr::eq(*child, node))
                {
                    child.swap_current.fetch_sub(self.bytes, Ordering::AcqRel);
                }
                return None;
            }
        }
        Some(SwapCharge {
            owner: self.owner.clone(),
            bytes: self.bytes,
        })
    }

    /// Reclaim is scoped to the account whose limit was hit. Its own
    /// protection only matters to pressure from *above* that account.
    /// When siblings overcommit a parent, share its effective budget in
    /// proportion to their protected usage, without recursing on the stack.
    fn protection(&self, root: &MemoryAccount, soft: bool) -> Option<u64> {
        let mut node = self.owner.as_ref();
        let mut budget = u64::MAX;
        let mut share = 1u64 << 32;
        while !core::ptr::eq(node, root) {
            let parent = node.parent.as_deref()?;
            let (this, up) = if soft {
                (&node.low, &parent.low)
            } else {
                (&node.minimum, &parent.minimum)
            };
            let local = this.protected.load(Ordering::Acquire);
            if share != 0 {
                let weighted = u128::from(local) * u128::from(share);
                budget = budget.min((weighted >> 32) as u64);
                let total = up.children.load(Ordering::Acquire).max(local);
                // The only protected sibling keeps its entire share. For
                // ordinary limits use native division, retaining the exact
                // wide result when the Q32 numerator needs more than 64 bits.
                share = if local == 0 {
                    0
                } else if total == local {
                    share
                } else if let Ok(small) = u64::try_from(weighted) {
                    small / total
                } else {
                    (weighted / u128::from(total)) as u64
                };
            }
            node = parent;
        }
        Some(if share == 0 || core::ptr::eq(root, self.owner.as_ref()) {
            0
        } else {
            budget
        })
    }

    pub fn owner_id(&self) -> u64 {
        self.owner.reclaim_id
    }

    /// A voluntary background scan should leave the owner's protected
    /// working set for the hierarchical reclaim path. This is a preference
    /// only. Local limit enforcement still apportions overcommitted budgets,
    /// and allocation failure can still trigger direct reclaim.
    pub fn background_reclaimable(&self, pending: usize) -> bool {
        let floor = self
            .owner
            .minimum
            .protected
            .load(Ordering::Acquire)
            .max(self.owner.low.protected.load(Ordering::Acquire));
        floor == 0 || self.remaining_after_batch(pending) >= floor
    }

    fn remaining_after_batch(&self, pending: usize) -> u64 {
        self.owner
            .current()
            .saturating_sub(self.bytes.saturating_mul(pending as u64 + 1))
    }

    /// Checking dirty candidates must not report a low event: writeback
    /// does not by itself take away the page.
    pub fn writeback_candidate(&self, root: &MemoryAccount, allow_low: bool) -> bool {
        self.eligible(root, 0, allow_low, false)
    }

    /// Called only on clean, unpinned file pages. Include the pending batch
    /// because those charges will drop after the cache lock is released.
    pub fn reclaimable(&self, root: &MemoryAccount, pending: usize, allow_low: bool) -> bool {
        self.eligible(root, pending, allow_low, true)
    }

    fn eligible(&self, root: &MemoryAccount, pending: usize, allow_low: bool, count: bool) -> bool {
        if !matches!(self.kind, MemoryKind::File) {
            return false;
        }
        let Some(minimum) = self.protection(root, false) else {
            return false;
        };
        let after = self.remaining_after_batch(pending);
        if after < minimum {
            return false;
        }
        let low = self.protection(root, true).unwrap_or_default();
        if after < low {
            if !allow_low {
                return false;
            }
            if !count {
                return true;
            }
            root.last_low_owner
                .store(self.owner_id(), Ordering::Relaxed);
            for node in self.owner.path() {
                node.low_events.fetch_add(1, Ordering::Relaxed);
            }
        }
        true
    }
}

impl Drop for MemoryCharge {
    fn drop(&mut self) {
        for node in self.owner.path() {
            node.counter(self.kind)
                .fetch_sub(self.bytes, Ordering::Relaxed);
            node.current.fetch_sub(self.bytes, Ordering::AcqRel);
            node.refresh_protection();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Barrier, thread};

    use super::*;
    use crate::CgroupNode;

    #[test]
    fn swap_reservations_follow_the_original_owner_and_unwind_denials() {
        let root = MemoryAccount::new(None);
        let parent = MemoryAccount::new(Some(root));
        let left = MemoryAccount::new(Some(parent.clone()));
        let right = MemoryAccount::new(Some(parent.clone()));
        let a = left.charge(4096, MemoryKind::Anon).ok().unwrap();
        let b = right.charge(4096, MemoryKind::Anon).ok().unwrap();
        parent.set_limit(MemoryLimit::SwapMax, "4k").unwrap();
        let stored = Arc::new(a.reserve_swap().unwrap());
        drop(a);
        assert_eq!(left.current(), 0);
        assert_eq!(left.swap_current(), 4096);
        assert!(b.reserve_swap().is_none());
        assert_eq!(right.swap_current(), 0);
        let child = stored.clone();
        drop(stored);
        parent.set_limit(MemoryLimit::SwapMax, "0").unwrap();
        assert_eq!(parent.swap_current(), 4096);
        drop(child);
        assert_eq!(parent.swap_current(), 0);
        assert!(b.reserve_swap().is_none());
        parent.set_limit(MemoryLimit::SwapMax, "max").unwrap();
        drop(b.reserve_swap().unwrap());
        assert_eq!(parent.swap_current(), 0);
        assert_eq!(right.swap_current(), 0);
    }

    #[test]
    fn background_scan_stops_at_protection_without_counting_low_events() {
        let root = MemoryAccount::new(None);
        let owner = MemoryAccount::new(Some(root.clone()));
        let pages = [(); 4].map(|_| owner.charge(4096, MemoryKind::File).ok().unwrap());
        let page = &pages[0];
        assert!(page.background_reclaimable(3));
        owner.set_limit(MemoryLimit::Min, "4k").unwrap();
        assert!(page.background_reclaimable(2));
        assert!(!page.background_reclaimable(3));
        owner.set_limit(MemoryLimit::Low, "12k").unwrap();
        assert!(page.background_reclaimable(0));
        assert!(!page.background_reclaimable(1));
        assert!(owner.events_text().contains("low 0\n"));
        assert!(page.reclaimable(&root, 1, true));
        assert!(owner.events_text().contains("low 1\n"));
        assert!(!page.reclaimable(&root, 3, true));
    }

    #[test]
    fn protected_cache_is_scoped_and_overcommit_is_proportional() {
        let root = MemoryAccount::new(None);
        let limit = MemoryAccount::new(Some(root.clone()));
        let other = MemoryAccount::new(Some(root));
        let parent = MemoryAccount::new(Some(limit.clone()));
        let a = MemoryAccount::new(Some(parent.clone()));
        let b = MemoryAccount::new(Some(parent.clone()));
        let charge = a.charge(16384, MemoryKind::File).ok().unwrap();
        let sibling = b.charge(16384, MemoryKind::File).ok().unwrap();
        assert!(!charge.reclaimable(&other, 0, true));
        for account in [&a, &b, &parent] {
            account.set_limit(MemoryLimit::Min, "16k").unwrap();
        }
        assert_eq!(charge.protection(&limit, false), Some(8192));
        assert_eq!(charge.protection(&parent, false), Some(16384));
        drop(sibling);
        assert_eq!(charge.protection(&limit, false), Some(16384));
        assert!(!charge.reclaimable(&limit, 0, true));
        for account in [&a, &parent] {
            account.set_limit(MemoryLimit::Min, "0").unwrap();
            account.set_limit(MemoryLimit::Low, "max").unwrap();
        }
        assert!(!charge.reclaimable(&limit, 0, false));
        assert!(charge.writeback_candidate(&limit, true));
        assert!(a.events_text().contains("low 0\n"));
        assert!(charge.reclaimable(&limit, 0, true));
        assert!(a.events_text().contains("low 1\n"));
        assert_eq!(limit.previous_low_owner(), charge.owner_id());
        drop(charge);
        assert_eq!(parent.low.children.load(Ordering::Acquire), 0);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn large_sibling_shares_keep_the_wide_numerator() {
        let root = MemoryAccount::new(None);
        let parent = MemoryAccount::new(Some(root.clone()));
        let a = MemoryAccount::new(Some(parent.clone()));
        let b = MemoryAccount::new(Some(parent.clone()));
        for account in [&a, &b, &parent] {
            account.set_limit(MemoryLimit::Min, "8g").unwrap();
        }
        let first = a.charge(8usize << 30, MemoryKind::File).ok().unwrap();
        let second = b.charge(8usize << 30, MemoryKind::File).ok().unwrap();
        assert_eq!(first.protection(&root, false), Some(4u64 << 30));
        drop(second);
        assert_eq!(first.protection(&root, false), Some(8u64 << 30));
    }

    #[test]
    fn victim_retirement_and_late_release_recheck_the_limiting_account() {
        let root = MemoryAccount::new(None);
        let limit = MemoryAccount::new(Some(root));
        limit.set_max("4k").unwrap();
        let charge = limit.charge(4096, MemoryKind::Anon).ok().unwrap();
        assert!(!limit.has_headroom(4096));
        let first = limit.try_select_victim(10).unwrap();
        assert!(limit.try_select_victim(11).is_none());
        let next = limit.try_select_victim(1_000_000_010).unwrap();
        drop(first);
        assert!(limit.try_select_victim(1_000_000_011).is_none());
        drop(charge);
        drop(next);
        assert!(limit.has_headroom(4096));
        assert!(!limit.has_headroom(4097));
        assert!(limit.try_select_victim(1_000_000_012).is_some());
    }

    #[test]
    fn limit_parse_is_checked_and_page_aligned() {
        let account = MemoryAccount::new(None);
        for (input, expected) in [
            ("0", "0\n"),
            ("4097", "8192\n"),
            ("1k", "4096\n"),
            (" 2M\n", "2097152\n"),
            ("max", "max\n"),
        ] {
            account.set_max(input).unwrap();
            assert_eq!(account.max_text(), expected);
        }
        for invalid in ["", "-1", "9x", "42 42", "16777216T", "18446744073709551615"] {
            assert_eq!(account.set_max(invalid), Err(CgroupError::InvalidInput));
            assert_eq!(account.max_text(), "max\n");
        }
    }

    #[test]
    fn nearest_enabled_owner_and_detached_account_lifetime() {
        let root = CgroupNode::new_root();
        let parent = root.create_child("parent").unwrap();
        let leaf = parent.create_child("leaf").unwrap();
        assert!(root.write_subtree_control("+memory +pids +bad").is_err());
        assert!(parent.available_controllers().is_empty());
        root.write_subtree_control("+memory +pids").unwrap();
        let aggregate = parent.memory().unwrap();
        assert!(Arc::ptr_eq(&leaf.memory_owner().unwrap(), aggregate));
        parent.write_subtree_control("+memory").unwrap();
        assert_eq!(
            root.write_subtree_control("-pids -memory"),
            Err(CgroupError::ResourceBusy)
        );
        assert_eq!(parent.available_controllers(), ["memory", "pids"]);
        let token = leaf
            .memory_owner()
            .unwrap()
            .charge(4096, MemoryKind::Shmem)
            .ok()
            .unwrap();
        assert_eq!(leaf.memory().unwrap().current(), 4096);
        parent.remove_child("leaf").unwrap();
        drop(leaf);
        let new = parent.create_child("leaf").unwrap();
        assert_eq!(new.memory().unwrap().current(), 0);
        assert_eq!(aggregate.stat_text(), "anon 0\nfile 4096\nshmem 4096\n");
        drop(token);
        assert_eq!(aggregate.current(), 0);
        assert_eq!(aggregate.peak(), 4096);
    }

    #[test]
    fn rejected_ancestor_charge_is_rolled_back_at_every_level() {
        let root = MemoryAccount::new(None);
        let top = MemoryAccount::new(Some(root));
        let middle = MemoryAccount::new(Some(top.clone()));
        let leaf = MemoryAccount::new(Some(middle.clone()));
        top.set_max("4K").unwrap();
        let first = leaf.charge(4096, MemoryKind::Anon).ok().unwrap();
        let denied = leaf.charge(4096, MemoryKind::File).err().unwrap();
        assert!(Arc::ptr_eq(&denied, &top));
        assert!(top.events_text().contains("max 1\noom 0\n"));
        denied.record_oom_kill();
        assert!(top.events_text().contains("max 1\noom 1\noom_kill 1\n"));
        assert!(leaf.events_text().contains("max 0\noom 0\n"));
        for account in [&top, &middle, &leaf] {
            assert_eq!(account.current(), 4096);
            assert_eq!(account.peak(), 4096);
            assert_eq!(account.stat_text(), "anon 4096\nfile 0\nshmem 0\n");
        }
        drop(first);
        assert!(leaf.charge(4096, MemoryKind::File).is_ok());
        assert_eq!(top.current(), 0);
    }

    #[test]
    fn sibling_charges_cannot_overcommit_parent() {
        let parent = MemoryAccount::new(Some(MemoryAccount::new(None)));
        parent.set_max("16K").unwrap();
        let start = Barrier::new(12);
        let reserved = Barrier::new(12);
        let winners = AtomicU64::new(0);
        thread::scope(|scope| {
            for _ in 0..12 {
                scope.spawn(|| {
                    let leaf = MemoryAccount::new(Some(parent.clone()));
                    start.wait();
                    let result = leaf.charge(4096, MemoryKind::Anon);
                    if result.is_ok() {
                        winners.fetch_add(1, Ordering::Relaxed);
                    }
                    reserved.wait();
                    drop(result);
                    assert_eq!(leaf.current(), 0);
                });
            }
        });
        assert_eq!(winners.load(Ordering::Relaxed), 4);
        assert_eq!(parent.peak(), 16384);
        assert_eq!(parent.current(), 0);
        assert!(parent.events_text().contains("max 8\n"));
    }
}
