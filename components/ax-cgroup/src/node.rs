use alloc::{
    collections::{BTreeMap, BTreeSet},
    string::{String, ToString},
    sync::{Arc, Weak},
    vec::Vec,
};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};

use crate::{CgroupError, CgroupResult, ProcessId, pids::PidsState, sync::RawSpinLock};

// Serialize hierarchy-dependent controller checks with their publication.
// Never held for task charging, migration, or reads.
static SUBTREE_CONTROL: RawSpinLock<()> = RawSpinLock::new(());
static NEXT_CGROUP_ID: AtomicU64 = AtomicU64::new(2);
const NESTED_CHILDREN_LOCK_SUBCLASS: u32 = 1;
const PIDS: u8 = 1;
const MEMORY: u8 = 2;
const CPUSET: u8 = 4;
const CPU: u8 = 8;
const ALL: u8 = PIDS | MEMORY | CPUSET | CPU;

fn names(mask: u8) -> &'static [&'static str] {
    match mask {
        PIDS => &["pids"],
        MEMORY => &["memory"],
        CPUSET => &["cpuset"],
        3 => &["memory", "pids"],
        5 => &["cpuset", "pids"],
        6 => &["cpuset", "memory"],
        7 => &["cpuset", "memory", "pids"],
        CPU => &["cpu"],
        9 => &["cpu", "pids"],
        10 => &["cpu", "memory"],
        11 => &["cpu", "memory", "pids"],
        12 => &["cpuset", "cpu"],
        13 => &["cpuset", "cpu", "pids"],
        14 => &["cpuset", "cpu", "memory"],
        ALL => &["cpuset", "cpu", "memory", "pids"],
        _ => &[],
    }
}

/// DAC attributes survive uncached directory lookups and remounts.
#[derive(Clone, Copy)]
pub struct CgroupPermissions {
    pub uid: u32,
    pub gid: u32,
    pub mode: u16,
}

/// A stable node in the cgroup v2 hierarchy.
pub struct CgroupNode {
    id: u64,
    name: String,
    parent: Option<Weak<Self>>,
    children: RawSpinLock<BTreeMap<String, Arc<Self>>>,
    members: RawSpinLock<BTreeSet<ProcessId>>,
    permissions: RawSpinLock<BTreeMap<&'static str, CgroupPermissions>>,
    pids: PidsState,
    pub(crate) cpu: crate::cpu::CpuState,
    online: AtomicBool,
    controllers: AtomicU8,
    memory: Arc<crate::MemoryAccount>,
    pins: AtomicUsize,
}

/// An ownership reference that prevents removal of a cgroup hierarchy node.
pub struct CgroupPin {
    node: Arc<CgroupNode>,
}

impl CgroupNode {
    pub(crate) fn new_root() -> Arc<Self> {
        Arc::new(Self {
            id: 1,
            name: String::new(),
            parent: None,
            children: RawSpinLock::new(BTreeMap::new()),
            members: RawSpinLock::new(BTreeSet::new()),
            permissions: RawSpinLock::new(BTreeMap::new()),
            pids: PidsState::new(),
            cpu: crate::cpu::CpuState::new(),
            online: AtomicBool::new(true),
            controllers: AtomicU8::new(0),
            memory: crate::MemoryAccount::new(None),
            pins: AtomicUsize::new(0),
        })
    }

    /// Return the stable internal node ID.
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// A removed directory may still have open descriptors and charged pages.
    pub fn is_online(&self) -> bool {
        self.online.load(Ordering::Acquire)
    }

    /// Return the local directory name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Upgrade and return the parent node.
    pub fn parent(&self) -> Option<Arc<Self>> {
        self.parent.as_ref().and_then(Weak::upgrade)
    }

    fn available(&self) -> u8 {
        match &self.parent {
            None => ALL,
            Some(parent) => parent
                .upgrade()
                .map_or(0, |node| node.controllers.load(Ordering::Acquire)),
        }
    }

    pub fn available_controllers(&self) -> &'static [&'static str] {
        names(self.available())
    }

    pub fn enabled_subtree_controllers(&self) -> &'static [&'static str] {
        names(self.controllers.load(Ordering::Acquire))
    }

    /// Parse the whole transaction before publishing a single controller mask.
    pub fn write_subtree_control(&self, data: &str) -> CgroupResult<()> {
        let mut enable = 0;
        let mut disable = 0;
        for token in data.split_whitespace() {
            let (bit, on) = match token {
                "+pids" => (PIDS, true),
                "-pids" => (PIDS, false),
                "+cpu" => (CPU, true),
                "-cpu" => (CPU, false),
                "+cpuset" => (CPUSET, true),
                "-cpuset" => (CPUSET, false),
                "+memory" => (MEMORY, true),
                "-memory" => (MEMORY, false),
                _ => return Err(CgroupError::InvalidInput),
            };
            if on {
                enable |= bit;
                disable &= !bit;
            } else {
                disable |= bit;
                enable &= !bit;
            }
        }

        let _control = SUBTREE_CONTROL.lock_irqsave();
        if enable & !self.available() != 0 {
            return Err(CgroupError::NotFound);
        }
        if disable != 0
            && self
                .children
                .lock_irqsave()
                .values()
                .any(|child| child.controllers.load(Ordering::Acquire) & disable != 0)
        {
            return Err(CgroupError::ResourceBusy);
        }
        // Serialize the no-internal-process rule with admission. The hierarchy
        // root is exempt, and only domain cgroups are supported.
        let members = self.members.lock_irqsave();
        if !self.is_online() {
            return Err(CgroupError::NotFound);
        }
        if enable != 0 && self.parent.is_some() && !members.is_empty() {
            return Err(CgroupError::ResourceBusy);
        }
        if enable & MEMORY != 0 {
            crate::memory::activate();
        }
        let old = self.controllers.load(Ordering::Relaxed);
        self.controllers
            .store((old | enable) & !disable, Ordering::Release);
        drop(members);
        if old & disable & CPU != 0 {
            for child in self.children.lock_irqsave().values() {
                child.cpu.bandwidth.reset();
            }
        }
        Ok(())
    }

    pub fn memory(&self) -> Option<&Arc<crate::MemoryAccount>> {
        (self.parent.is_some() && self.available() & MEMORY != 0).then_some(&self.memory)
    }

    /// A descendant without its own controller charges the nearest enabled ancestor.
    pub fn memory_owner(&self) -> Option<Arc<crate::MemoryAccount>> {
        if self.parent.is_none() {
            return None;
        }
        if let Some(account) = self.memory() {
            return Some(account.clone());
        }
        let mut parent = self.parent();
        while let Some(node) = parent {
            if let Some(account) = node.memory() {
                return Some(account.clone());
            }
            parent = node.parent();
        }
        None
    }

    /// Return whether this non-root cgroup exposes pids interface files.
    pub fn has_pids_interface(&self) -> bool {
        self.parent.is_some() && self.available_controllers().contains(&"pids")
    }

    /// Render `pids.max`.
    pub fn pids_max_text(&self) -> CgroupResult<String> {
        self.require_pids_interface()?;
        Ok(self.pids.maximum_text())
    }

    /// Render `pids.current`.
    pub fn pids_current_text(&self) -> CgroupResult<String> {
        self.require_pids_interface()?;
        Ok(self.pids.current_text())
    }

    /// Render the lifetime high-water mark from `pids.peak`.
    pub fn pids_peak_text(&self) -> CgroupResult<String> {
        self.require_pids_interface()?;
        Ok(self.pids.peak_text())
    }

    /// Render `pids.events`.
    pub fn pids_events_text(&self) -> CgroupResult<String> {
        self.require_pids_interface()?;
        Ok(self.pids.events_text())
    }

    /// Update `pids.max`.
    pub fn write_pids_max(&self, data: &str) -> CgroupResult<()> {
        self.require_pids_interface()?;
        self.pids.set_maximum(data)
    }

    /// Create a direct child.
    pub fn create_child(self: &Arc<Self>, name: &str) -> CgroupResult<Arc<Self>> {
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return Err(CgroupError::InvalidInput);
        }

        let mut children = self.children.lock_irqsave();
        if !self.is_online() {
            return Err(CgroupError::NotFound);
        }
        if children.contains_key(name) {
            return Err(CgroupError::AlreadyExists);
        }
        let child = Arc::new(Self {
            id: NEXT_CGROUP_ID.fetch_add(1, Ordering::Relaxed),
            name: name.to_string(),
            parent: Some(Arc::downgrade(self)),
            children: RawSpinLock::new(BTreeMap::new()),
            members: RawSpinLock::new(BTreeSet::new()),
            permissions: RawSpinLock::new(BTreeMap::new()),
            pids: PidsState::new(),
            cpu: crate::cpu::CpuState::new(),
            online: AtomicBool::new(true),
            controllers: AtomicU8::new(0),
            memory: crate::MemoryAccount::new(Some(self.memory.clone())),
            pins: AtomicUsize::new(0),
        });
        children.insert(name.to_string(), Arc::clone(&child));
        Ok(child)
    }

    /// Look up a direct child.
    pub fn lookup_child(&self, name: &str) -> CgroupResult<Arc<Self>> {
        self.children
            .lock_irqsave()
            .get(name)
            .cloned()
            .ok_or(CgroupError::NotFound)
    }

    /// List direct child names.
    pub fn child_names(&self) -> Vec<String> {
        self.children.lock_irqsave().keys().cloned().collect()
    }

    /// Remove an empty, unpinned direct child.
    pub fn remove_child(&self, name: &str) -> CgroupResult<()> {
        let mut children = self.children.lock_irqsave();
        let child = children.get(name).cloned().ok_or(CgroupError::NotFound)?;
        // Parent and child nodes share the `children` lock class. Hierarchy
        // removal always acquires the direct child's lock below its parent's.
        let descendants = child
            .children
            .lock_irqsave_nested(NESTED_CHILDREN_LOCK_SUBCLASS);
        if !descendants.is_empty() {
            return Err(CgroupError::DirectoryNotEmpty);
        }
        let members = child.members.lock_irqsave();
        if !members.is_empty() || child.pins.load(Ordering::Acquire) != 0 {
            return Err(CgroupError::ResourceBusy);
        }
        child.online.store(false, Ordering::Release);
        child.cpu.bandwidth.reset();
        children.remove(name);
        Ok(())
    }

    /// Return a sorted snapshot of member process IDs.
    pub fn members(&self) -> Vec<ProcessId> {
        self.members.lock_irqsave().iter().copied().collect()
    }

    pub fn permissions(&self, name: &'static str, default_mode: u16) -> CgroupPermissions {
        self.permissions
            .lock_irqsave()
            .get(name)
            .copied()
            .unwrap_or(CgroupPermissions {
                uid: 0,
                gid: 0,
                mode: default_mode,
            })
    }

    pub fn update_permissions(
        &self,
        name: &'static str,
        default_mode: u16,
        owner: Option<(u32, u32)>,
        mode: Option<u16>,
    ) {
        if owner.is_none() && mode.is_none() {
            return;
        }
        let mut files = self.permissions.lock_irqsave();
        let attrs = files.entry(name).or_insert(CgroupPermissions {
            uid: 0,
            gid: 0,
            mode: default_mode,
        });
        if let Some((uid, gid)) = owner {
            attrs.uid = uid;
            attrs.gid = gid;
        }
        if let Some(mode) = mode {
            attrs.mode = mode;
        }
    }

    pub fn common_ancestor(self: &Arc<Self>, other: &Arc<Self>) -> Option<Arc<Self>> {
        let mut left = ancestry(self);
        let mut right = ancestry(other);
        let mut common = None;
        while let (Some(a), Some(b)) = (left.pop(), right.pop()) {
            if !Arc::ptr_eq(&a, &b) {
                break;
            }
            common = Some(a);
        }
        common
    }

    pub fn contains_node(&self, node: &Arc<Self>) -> bool {
        if core::ptr::eq(self, node.as_ref()) {
            return true;
        }
        let mut parent = node.parent();
        while let Some(current) = parent {
            if core::ptr::eq(self, current.as_ref()) {
                return true;
            }
            parent = current.parent();
        }
        false
    }

    /// Return each process once, even if it has several threads or migrates
    /// between siblings while the caller enumerates the subtree.
    pub fn subtree_members(&self) -> Vec<ProcessId> {
        let tasks = crate::membership::task_snapshot();
        let mut members: Vec<_> = tasks
            .into_iter()
            .filter_map(|(pid, node)| self.contains_node(&node).then_some(pid))
            .collect();
        members.sort_unstable();
        members.dedup();
        members
    }

    /// A pending pids reservation alone does not populate a cgroup.
    pub fn populated(&self) -> bool {
        crate::membership::task_snapshot()
            .iter()
            .any(|(_, node)| self.contains_node(node))
    }

    pub(crate) fn check_admission(&self) -> CgroupResult<()> {
        if !self.is_online() {
            return Err(CgroupError::NotFound);
        }
        if self.parent.is_some() && self.controllers.load(Ordering::Acquire) != 0 {
            return Err(CgroupError::ResourceBusy);
        }
        Ok(())
    }

    pub(crate) fn add_member(&self, pid: ProcessId) -> CgroupResult<()> {
        let mut members = self.members.lock_irqsave();
        self.check_admission()?;
        members
            .insert(pid)
            .then_some(())
            .ok_or(CgroupError::ResourceBusy)
    }

    pub(crate) fn remove_member(&self, pid: ProcessId) -> bool {
        self.members.lock_irqsave().remove(&pid)
    }

    pub(crate) fn has_member(&self, pid: ProcessId) -> bool {
        self.members.lock_irqsave().contains(&pid)
    }

    pub(crate) fn try_charge_pids(&self) -> CgroupResult<()> {
        // Keep counts up to date while disabled, without enforcing a hidden
        // pids.max left over from an earlier controller configuration.
        if self.parent.is_some() && !self.has_pids_interface() {
            self.pids.charge_unchecked(1);
            return Ok(());
        }
        self.pids.try_charge()
    }

    pub(crate) fn charge_pids_unchecked(&self, count: u64) {
        self.pids.charge_unchecked(count);
    }

    pub(crate) fn uncharge_pids(&self, count: u64) {
        self.pids.uncharge(count);
    }

    pub(crate) fn record_pids_max_event(&self) {
        self.pids.record_max_event();
    }

    /// Pin this node as a namespace or mounted hierarchy root.
    pub fn pin(self: &Arc<Self>) -> CgroupPin {
        self.pins.fetch_add(1, Ordering::AcqRel);
        CgroupPin {
            node: Arc::clone(self),
        }
    }

    fn require_pids_interface(&self) -> CgroupResult<()> {
        self.has_pids_interface()
            .then_some(())
            .ok_or(CgroupError::NotFound)
    }
}

impl CgroupPin {
    /// Clone the pinned node handle without creating another logical pin.
    pub fn node(&self) -> Arc<CgroupNode> {
        Arc::clone(&self.node)
    }
}

impl Drop for CgroupPin {
    fn drop(&mut self) {
        let previous = self.node.pins.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(previous > 0, "cgroup pin count underflow");
    }
}

fn ancestry(node: &Arc<CgroupNode>) -> Vec<Arc<CgroupNode>> {
    let mut nodes = Vec::new();
    let mut current = Some(Arc::clone(node));
    while let Some(node) = current {
        current = node.parent();
        nodes.push(node);
    }
    nodes
}

pub(crate) fn relative_path(root: &Arc<CgroupNode>, target: &Arc<CgroupNode>) -> String {
    if Arc::ptr_eq(root, target) {
        return "/".to_string();
    }

    let root_path = ancestry(root);
    let target_path = ancestry(target);
    let mut root_unique = root_path.len();
    let mut target_unique = target_path.len();
    while root_unique > 0
        && target_unique > 0
        && Arc::ptr_eq(&root_path[root_unique - 1], &target_path[target_unique - 1])
    {
        root_unique -= 1;
        target_unique -= 1;
    }

    let mut path = String::from("/");
    for index in 0..root_unique {
        if index != 0 {
            path.push('/');
        }
        path.push_str("..");
    }
    for node in target_path[..target_unique].iter().rev() {
        if path != "/" && !path.ends_with('/') {
            path.push('/');
        }
        path.push_str(node.name());
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_paths_relative_to_namespace_root() {
        let root = CgroupNode::new_root();
        let parent = root.create_child("parent").unwrap();
        let child = parent.create_child("child").unwrap();
        let sibling = root.create_child("sibling").unwrap();

        assert_eq!(relative_path(&parent, &parent), "/");
        assert_eq!(relative_path(&parent, &child), "/child");
        assert_eq!(relative_path(&child, &parent), "/..");
        assert_eq!(relative_path(&child, &sibling), "/../../sibling");
    }

    #[test]
    fn rejects_removal_while_node_is_pinned() {
        let root = CgroupNode::new_root();
        let child = root.create_child("child").unwrap();
        let incidental_reference = child.clone();
        let pin = child.pin();
        drop(child);

        assert_eq!(root.remove_child("child"), Err(CgroupError::ResourceBusy));

        drop(pin);
        assert_eq!(root.remove_child("child"), Ok(()));
        assert_eq!(incidental_reference.name(), "child");
    }

    #[test]
    fn exposes_pids_only_after_the_parent_enables_it() {
        let root = CgroupNode::new_root();
        let child = root.create_child("child").unwrap();

        assert_eq!(
            root.available_controllers(),
            ["cpuset", "cpu", "memory", "pids"]
        );
        assert!(!child.has_pids_interface());
        assert_eq!(child.pids_max_text(), Err(CgroupError::NotFound));
        assert_eq!(child.pids_peak_text(), Err(CgroupError::NotFound));

        root.write_subtree_control("+pids").unwrap();

        assert!(child.has_pids_interface());
        assert_eq!(child.pids_max_text(), Ok(String::from("max\n")));
        assert_eq!(child.pids_peak_text(), Ok(String::from("0\n")));
    }

    #[test]
    fn supports_multi_token_pids_subtree_updates() {
        let root = CgroupNode::new_root();
        let child = root.create_child("child").unwrap();

        root.write_subtree_control("+pids\n").unwrap();
        assert!(child.has_pids_interface());

        root.write_subtree_control("-pids\n").unwrap();
        assert!(!child.has_pids_interface());

        // Clearing an already clear controller is a no-op, like Linux.
        root.write_subtree_control("-pids").unwrap();
        assert!(!child.has_pids_interface());

        // Later tokens override earlier tokens in the same write.
        root.write_subtree_control("  +pids -pids +pids  ").unwrap();
        assert!(child.has_pids_interface());

        // An empty write performs no state transition.
        root.write_subtree_control("").unwrap();
        assert!(child.has_pids_interface());
    }

    #[test]
    fn rejects_invalid_subtree_control_updates_atomically() {
        let root = CgroupNode::new_root();
        let child = root.create_child("child").unwrap();

        assert_eq!(
            root.write_subtree_control("pids"),
            Err(CgroupError::InvalidInput)
        );
        assert_eq!(
            root.write_subtree_control("+pids +invalid"),
            Err(CgroupError::InvalidInput)
        );
        assert!(!child.has_pids_interface());

        // The unavailable controller is not enabled despite the valid token.
        let nested = root.create_child("nested").unwrap();
        assert_eq!(
            nested.write_subtree_control("+pids"),
            Err(CgroupError::NotFound)
        );
        assert!(!nested.has_pids_interface());
    }

    #[test]
    fn refuses_to_disable_pids_while_a_child_uses_it() {
        let root = CgroupNode::new_root();
        root.write_subtree_control("+pids").unwrap();
        let child = root.create_child("child").unwrap();
        child.write_subtree_control("+pids").unwrap();

        assert_eq!(
            root.write_subtree_control("-pids"),
            Err(CgroupError::ResourceBusy)
        );
        assert!(child.has_pids_interface());

        root.remove_child("child").unwrap();
        root.write_subtree_control("-pids").unwrap();
        assert!(root.enabled_subtree_controllers().is_empty());
    }

    #[test]
    fn parent_disable_and_child_enable_are_serialized() {
        use std::{sync::Barrier, thread};
        let root = CgroupNode::new_root();
        let child = root.create_child("child").unwrap();
        for _ in 0..32 {
            root.write_subtree_control("+pids").unwrap();
            let barrier = Barrier::new(2);
            thread::scope(|scope| {
                let parent = scope.spawn(|| {
                    barrier.wait();
                    root.write_subtree_control("-pids")
                });
                barrier.wait();
                let enable = child.write_subtree_control("+pids");
                let disable = parent.join().unwrap();
                assert!(matches!(
                    (enable, disable),
                    (Ok(()), Err(CgroupError::ResourceBusy)) | (Err(CgroupError::NotFound), Ok(()))
                ));
            });
            child.write_subtree_control("-pids").unwrap();
        }
    }

    #[test]
    fn removes_empty_child_from_dynamic_parent() {
        let root = CgroupNode::new_root();
        let parent = root.create_child("parent").unwrap();
        let child = parent.create_child("child").unwrap();
        assert!(parent.child_names().contains(&"child".to_string()));
        assert!(child.child_names().is_empty());

        assert_eq!(parent.remove_child("child"), Ok(()));
    }
}
