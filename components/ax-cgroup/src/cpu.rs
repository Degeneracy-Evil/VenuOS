//! CPU usage and cpuset configuration for the unified hierarchy.

use alloc::{string::String, sync::Arc, vec, vec::Vec};
use core::{
    fmt::Write,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{CgroupError, CgroupNode, CgroupResult, sync::RawSpinLock};

pub(crate) struct CpuState {
    // An empty request inherits the parent's effective mask.
    cpus: RawSpinLock<Arc<[usize]>>,
    mems: RawSpinLock<Arc<[usize]>>,
    pub(crate) bandwidth: crate::bandwidth::Bandwidth,
    user: AtomicU64,
    system: AtomicU64,
}

impl CpuState {
    pub(crate) fn runtime(&self) -> u64 {
        self.user
            .load(Ordering::Relaxed)
            .saturating_add(self.system.load(Ordering::Relaxed))
    }

    pub(crate) fn new() -> Self {
        Self {
            cpus: RawSpinLock::new(Arc::from([])),
            mems: RawSpinLock::new(Arc::from([])),
            bandwidth: crate::bandwidth::Bandwidth::new(),
            user: AtomicU64::new(0),
            system: AtomicU64::new(0),
        }
    }
}

fn parse_list(input: &str, count: usize) -> CgroupResult<Arc<[usize]>> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(Arc::from([]));
    }
    let parse = |s: &str| {
        s.parse::<usize>()
            .ok()
            .filter(|&i| i < count && s.as_bytes()[0].is_ascii_digit())
            .ok_or(CgroupError::InvalidInput)
    };
    let mut selected = vec![false; count];
    for item in input.split(',') {
        let (start, end) = item.split_once('-').unwrap_or((item, item));
        let (start, end) = (parse(start)?, parse(end)?);
        if start > end {
            return Err(CgroupError::InvalidInput);
        }
        selected[start..=end].fill(true);
    }
    Ok((0..count).filter(|&i| selected[i]).collect())
}

fn list_text(mask: &[usize]) -> String {
    let mut text = String::new();
    let mut items = mask.iter().copied().peekable();
    while let Some(first) = items.next() {
        if !text.is_empty() {
            text.push(',');
        }
        let mut last = first;
        while items.next_if_eq(&(last + 1)).is_some() {
            last += 1;
        }
        let _ = write!(text, "{first}");
        if last != first {
            let _ = write!(text, "-{last}");
        }
    }
    text.push('\n');
    text
}

impl CgroupNode {
    pub fn has_cpuset(&self) -> bool {
        self.available_controllers().contains(&"cpuset")
    }

    /// Commit a scheduler runtime delta once at each level, including root.
    pub fn account_cpu(&self, user: u64, system: u64) {
        let add = |cpu: &CpuState| {
            if user != 0 {
                cpu.user.fetch_add(user, Ordering::Relaxed);
            }
            if system != 0 {
                cpu.system.fetch_add(system, Ordering::Relaxed);
            }
        };
        add(&self.cpu);
        let mut ancestor = self.parent();
        while let Some(group) = ancestor {
            add(&group.cpu);
            ancestor = group.parent();
        }
    }

    pub fn cpu_stat(&self) -> String {
        let user = self.cpu.user.load(Ordering::Relaxed);
        let system = self.cpu.system.load(Ordering::Relaxed);
        alloc::format!(
            "usage_usec {}\nuser_usec {}\nsystem_usec {}\n",
            user.saturating_add(system) / 1000,
            user / 1000,
            system / 1000
        )
    }

    fn request(&self, mems: bool) -> &RawSpinLock<Arc<[usize]>> {
        if mems { &self.cpu.mems } else { &self.cpu.cpus }
    }

    pub fn set_cpuset(&self, mems: bool, count: usize, input: &str) -> CgroupResult<()> {
        if self.parent().is_none() || !self.has_cpuset() || !self.is_online() {
            return Err(CgroupError::NotFound);
        }
        let mask = parse_list(input, count)?;
        *self.request(mems).lock_irqsave() = mask;
        Ok(())
    }

    pub fn effective_set(self: &Arc<Self>, mems: bool, count: usize) -> Vec<usize> {
        let mut path = Vec::new();
        let mut current = Some(self.clone());
        while let Some(group) = current {
            if group.has_cpuset() {
                let request = group.request(mems).lock_irqsave().clone();
                if !request.is_empty() {
                    path.push(request);
                }
            }
            current = group.parent();
        }
        let mut allowed: Vec<_> = (0..count).collect();
        for requested in path.iter().rev() {
            // A disjoint request acts like an empty one in a v2 hierarchy.
            if allowed.iter().any(|id| requested.binary_search(id).is_ok()) {
                allowed.retain(|id| requested.binary_search(id).is_ok());
            }
        }
        allowed
    }

    pub fn cpuset_text(self: &Arc<Self>, mems: bool, count: usize, effective: bool) -> String {
        if effective {
            list_text(&self.effective_set(mems, count))
        } else {
            let request = self.request(mems).lock_irqsave().clone();
            list_text(&request)
        }
    }

    /// Count the root and online groups with the selected controller.
    pub fn controller_count(self: &Arc<Self>, name: &str) -> usize {
        let mut pending = vec![self.clone()];
        let mut count = 0;
        while let Some(group) = pending.pop() {
            if group.available_controllers().contains(&name) {
                count += 1;
            }
            for child in group.child_names() {
                if let Ok(node) = group.lookup_child(&child) {
                    pending.push(node);
                }
            }
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpuset_list_is_canonical_and_invalid_updates_are_atomic() {
        let root = CgroupNode::new_root();
        let leaf = root.create_child("leaf").unwrap();
        assert!(!leaf.has_cpuset());
        root.write_subtree_control("+cpuset +memory +pids").unwrap();
        leaf.set_cpuset(false, 128, "65,7-9,2,64,7,127\n").unwrap();
        for bad in ["3-1", "-1", "+1", "128", "1-128", "2,,3", "0, ", "3-4-5"] {
            assert_eq!(
                leaf.set_cpuset(false, 128, bad),
                Err(CgroupError::InvalidInput)
            );
        }
        assert_eq!(leaf.cpuset_text(false, 128, false), "2,7-9,64-65,127\n");
        assert_eq!(leaf.cpuset_text(true, 1, true), "0\n");
    }

    #[test]
    fn descendant_masks_track_intersection_disjoint_fallback_and_disable() {
        let root = CgroupNode::new_root();
        root.write_subtree_control("+cpuset").unwrap();
        let parent = root.create_child("parent").unwrap();
        parent.write_subtree_control("+cpuset").unwrap();
        let leaf = parent.create_child("leaf").unwrap();
        assert_eq!(root.controller_count("cpuset"), 3);
        parent.set_cpuset(false, 8, "2-4").unwrap();
        assert_eq!(leaf.cpuset_text(false, 8, true), "2-4\n");
        leaf.set_cpuset(false, 8, "0-2").unwrap();
        assert_eq!(leaf.cpuset_text(false, 8, true), "2\n");
        parent.set_cpuset(false, 8, "5-6").unwrap();
        assert_eq!(leaf.cpuset_text(false, 8, true), "5-6\n");
        parent.set_cpuset(false, 8, "\n").unwrap();
        assert_eq!(leaf.cpuset_text(false, 8, true), "0-2\n");
        parent.write_subtree_control("-cpuset").unwrap();
        assert_eq!(root.controller_count("cpuset"), 2);
        assert_eq!(leaf.cpuset_text(false, 8, true), "0-7\n");
    }

    #[test]
    fn ancestor_usage_survives_removal_without_charging_siblings() {
        let root = CgroupNode::new_root();
        let a = root.create_child("a").unwrap();
        let b = root.create_child("b").unwrap();
        a.account_cpu(1100, 2500);
        root.remove_child("a").unwrap();
        b.account_cpu(900, 500);
        assert_eq!(
            root.cpu_stat(),
            "usage_usec 5\nuser_usec 2\nsystem_usec 3\n"
        );
        assert_eq!(b.cpu_stat(), "usage_usec 1\nuser_usec 0\nsystem_usec 0\n");
    }
}
