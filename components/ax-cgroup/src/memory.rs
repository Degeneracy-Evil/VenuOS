//! Physical allocation accounting. A charge follows the allocation, including
//! through migration, page-table splits, and removal of its original directory.

use alloc::{format, string::String, sync::Arc};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::{CgroupError, CgroupResult};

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

/// Separate from CgroupNode so retained cache pages keep just the accounting
/// chain alive. There are no links back to a directory or process.
pub struct MemoryAccount {
    parent: Option<Arc<Self>>,
    current: AtomicU64,
    peak: AtomicU64,
    maximum: AtomicU64,
    anon: AtomicU64,
    file: AtomicU64,
    shmem: AtomicU64,
    max_events: AtomicU64,
    oom: AtomicU64,
    oom_kill: AtomicU64,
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
            anon: AtomicU64::new(0),
            file: AtomicU64::new(0),
            shmem: AtomicU64::new(0),
            max_events: AtomicU64::new(0),
            oom: AtomicU64::new(0),
            oom_kill: AtomicU64::new(0),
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

    /// Count only fatal demand faults, never speculative or syscall failures.
    pub fn record_oom_kill(&self) {
        for node in self.path() {
            node.oom.fetch_add(1, Ordering::Relaxed);
            node.oom_kill.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn current(&self) -> u64 {
        self.current.load(Ordering::Acquire)
    }

    pub fn peak(&self) -> u64 {
        self.peak.load(Ordering::Acquire)
    }

    pub fn max_text(&self) -> String {
        match self.maximum.load(Ordering::Acquire) {
            u64::MAX => String::from("max\n"),
            bytes => format!("{bytes}\n"),
        }
    }

    pub fn set_max(&self, input: &str) -> CgroupResult<()> {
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
        self.maximum.store(bytes, Ordering::Release);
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
        format!("low 0\nhigh 0\nmax {max}\noom {oom}\noom_kill {killed}\n")
    }
}

impl Drop for MemoryCharge {
    fn drop(&mut self) {
        for node in self.owner.path() {
            node.counter(self.kind)
                .fetch_sub(self.bytes, Ordering::Relaxed);
            node.current.fetch_sub(self.bytes, Ordering::AcqRel);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Barrier, thread};

    use super::*;
    use crate::CgroupNode;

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
