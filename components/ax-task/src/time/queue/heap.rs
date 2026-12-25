//! Allocation-once binary min-heap for value-owned task deadlines.

use alloc::{sync::Arc, vec::Vec};

use super::{TaskDeadlineClass, TaskDeadlineKind, TaskDeadlineNodeId, TaskDeadlineToken};
use crate::{
    thread::{ThreadCore, ThreadId},
    time::MonotonicDeadline,
};

#[derive(Debug)]
pub(super) struct TimerEntry {
    deadline: MonotonicDeadline,
    thread: ThreadId,
    token: TaskDeadlineToken,
    kind: TaskDeadlineKind,
    class: TaskDeadlineClass,
    park_thread: Option<Arc<ThreadCore>>,
}

impl TimerEntry {
    pub(super) fn new(
        deadline: MonotonicDeadline,
        thread: ThreadId,
        token: TaskDeadlineToken,
        kind: TaskDeadlineKind,
        class: TaskDeadlineClass,
        park_thread: Option<Arc<ThreadCore>>,
    ) -> Self {
        Self {
            deadline,
            thread,
            token,
            kind,
            class,
            park_thread,
        }
    }

    pub(super) const fn deadline(&self) -> MonotonicDeadline {
        self.deadline
    }

    pub(super) const fn thread(&self) -> ThreadId {
        self.thread
    }

    pub(super) const fn token(&self) -> TaskDeadlineToken {
        self.token
    }

    pub(super) const fn kind(&self) -> TaskDeadlineKind {
        self.kind
    }

    pub(super) const fn class(&self) -> TaskDeadlineClass {
        self.class
    }

    pub(super) fn take_park_thread(&mut self) -> Option<Arc<ThreadCore>> {
        self.park_thread.take()
    }

    pub(super) fn precedes(&self, other: &Self) -> bool {
        self.deadline < other.deadline
            || (self.deadline == other.deadline
                && (self.thread.as_u64() < other.thread.as_u64()
                    || (self.thread == other.thread
                        && (self.token.node().as_u64() < other.token.node().as_u64()
                            || (self.token.node() == other.token.node()
                                && self.token.generation() < other.token.generation())))))
    }
}

#[derive(Debug)]
pub(super) struct TimerHeap {
    entries: Vec<TimerEntry>,
    // Negative lookup filter for rearm checks. Entries change position on
    // every sift, but their bucket occupancy changes only on insert/remove.
    // Collisions always fall back to the full generation-aware comparison.
    node_counts: Vec<usize>,
    capacity: usize,
}

impl TimerHeap {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            node_counts: alloc::vec![0; capacity.min(2048).next_power_of_two()],
            capacity,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn is_full(&self) -> bool {
        self.entries.len() == self.capacity
    }

    fn bucket(&self, node: TaskDeadlineNodeId) -> usize {
        node.as_u64() as usize & (self.node_counts.len() - 1)
    }

    pub(super) fn contains_node(&self, node: TaskDeadlineNodeId) -> bool {
        !self.entries.is_empty()
            && self.node_counts[self.bucket(node)] != 0
            && self.entries.iter().any(|entry| entry.token().node() == node)
    }

    pub(super) fn peek(&self) -> Option<&TimerEntry> {
        self.entries.first()
    }

    pub(super) fn push(&mut self, entry: TimerEntry) {
        assert!(
            !self.is_full(),
            "fixed task deadline heap capacity invariant violated"
        );
        let bucket = self.bucket(entry.token().node());
        self.node_counts[bucket] += 1;
        self.entries.push(entry);
        self.sift_up(self.entries.len() - 1);
    }

    pub(super) fn pop_min(&mut self) -> Option<TimerEntry> {
        self.entries.first()?;
        Some(self.remove_at(0))
    }

    pub(super) fn remove(
        &mut self,
        thread: ThreadId,
        token: TaskDeadlineToken,
        kind: TaskDeadlineKind,
    ) -> Option<TimerEntry> {
        let index = self.entries.iter().position(|entry| {
            entry.thread() == thread && entry.token() == token && entry.kind() == kind
        })?;
        Some(self.remove_at(index))
    }

    pub(super) fn remove_node(&mut self, node: TaskDeadlineNodeId) -> Option<TimerEntry> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.token().node() == node)?;
        Some(self.remove_at(index))
    }

    fn remove_at(&mut self, index: usize) -> TimerEntry {
        let removed = self.entries.swap_remove(index);
        let bucket = self.bucket(removed.token().node());
        self.node_counts[bucket] -= 1;
        if index < self.entries.len() {
            if index > 0 && self.entries[index].precedes(&self.entries[(index - 1) / 2]) {
                self.sift_up(index);
            } else {
                self.sift_down(index);
            }
        }
        removed
    }

    fn sift_up(&mut self, mut index: usize) {
        while index > 0 {
            let parent = (index - 1) / 2;
            if !self.entries[index].precedes(&self.entries[parent]) {
                break;
            }
            self.entries.swap(index, parent);
            index = parent;
        }
    }

    fn sift_down(&mut self, mut index: usize) {
        loop {
            let left = index * 2 + 1;
            if left >= self.entries.len() {
                return;
            }
            let right = left + 1;
            let child = if right < self.entries.len()
                && self.entries[right].precedes(&self.entries[left])
            {
                right
            } else {
                left
            };
            if !self.entries[child].precedes(&self.entries[index]) {
                return;
            }
            self.entries.swap(index, child);
            index = child;
        }
    }
}
