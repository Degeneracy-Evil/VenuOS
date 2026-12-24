use alloc::{collections::BTreeMap, string::String, sync::Arc, vec::Vec};
use core::{
    fmt::Write,
    sync::atomic::{AtomicU64, Ordering},
};

use axfs_ng_vfs::{VfsError, VfsResult};

use crate::{StarryError, StarryResult, sync::RawSpinLock, task::Cred};

pub(crate) type Namespace = Arc<RawSpinLock<UserNamespace>>;
pub static ROOT_USER_NS: ax_lazyinit::LazyLock<Namespace> =
    ax_lazyinit::LazyLock::new(|| Arc::new(RawSpinLock::new(UserNamespace::new_root())));
static NEXT_USER_NS_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
struct Extent {
    inside: u32,
    global: u32,
    count: u32,
}

/// Credentials keep kernel IDs. Only translate at the user ABI boundary.
/// None is the initial namespace's identity map. An empty slice maps no IDs.
#[derive(Clone, Default)]
pub(crate) struct IdMap(Option<Arc<[Extent]>>);

impl IdMap {
    fn range(&self, id: u32, count: u32) -> Option<u32> {
        if count == 0 || id.checked_add(count).is_none() {
            return None;
        }
        let Some(extents) = &self.0 else {
            return Some(id);
        };
        extents.iter().find_map(|e| {
            let delta = id.checked_sub(e.inside)?;
            (delta.checked_add(count)? <= e.count).then(|| e.global + delta)
        })
    }
    pub fn global(&self, id: u32) -> StarryResult<u32> {
        self.range(id, 1).ok_or(StarryError::InvalidInput)
    }
    pub fn change(&self, id: u32) -> StarryResult<u32> {
        if id == u32::MAX {
            Ok(id)
        } else {
            self.global(id)
        }
    }
    fn local(&self, id: u32) -> Option<u32> {
        let Some(extents) = &self.0 else {
            return Some(id);
        };
        extents.iter().find_map(|e| {
            let delta = id.checked_sub(e.global)?;
            (delta < e.count).then(|| e.inside + delta)
        })
    }
    pub fn visible(&self, id: u32) -> u32 {
        self.local(id).unwrap_or(65534)
    }
    fn empty(&self) -> bool {
        self.0.as_ref().is_some_and(|m| m.is_empty())
    }
}

pub struct UserNamespace {
    pub id: u64,
    pub(crate) owner_uid: u32,
    pub(crate) parent: Option<Namespace>,
    depth: u8,
    maps: [IdMap; 2],
    pub(crate) deny_groups: bool,
    pub(crate) limit: u32,
    children: BTreeMap<u32, u32>,
}

impl UserNamespace {
    pub fn new_root() -> Self {
        Self {
            id: NEXT_USER_NS_ID.fetch_add(1, Ordering::Relaxed),
            owner_uid: 0,
            parent: None,
            depth: 0,
            maps: Default::default(),
            deny_groups: false,
            limit: 65536,
            children: BTreeMap::new(),
        }
    }
    pub(crate) fn child(parent: &Namespace, owner_uid: u32) -> StarryResult<Self> {
        let mut child = Self::new_root();
        child.maps = [IdMap(Some(Arc::from([]))), IdMap(Some(Arc::from([])))];
        let mut ns = parent.lock_irqsave();
        if ns.depth > 32 || ns.children.get(&owner_uid).copied().unwrap_or(0) >= ns.limit {
            return Err(StarryError::StorageFull);
        }
        *ns.children.entry(owner_uid).or_default() += 1;
        child.depth = ns.depth + 1;
        child.deny_groups = ns.deny_groups;
        child.owner_uid = owner_uid;
        child.parent = Some(parent.clone());
        Ok(child)
    }
    pub(crate) fn map(&self, gid: bool) -> IdMap {
        self.maps[gid as usize].clone()
    }
    /// Limit namespace-local ID authority to explicitly delegated IDs.
    /// Do not add capabilities to the initial namespace credential.
    pub(crate) fn can_set_local_ids(&self, uid: u32) -> bool {
        self.parent.is_some() && (uid == self.owner_uid || self.maps[0].local(uid) == Some(0))
    }
    pub(crate) fn may_setgroups(&self) -> bool {
        !self.deny_groups && !self.maps[1].empty()
    }
    pub(crate) fn read_map(target: &Namespace, reader: &Namespace, gid: bool) -> String {
        let (map, parent) = {
            let ns = target.lock_irqsave();
            (ns.map(gid), ns.parent.clone())
        };
        let outside = if Arc::ptr_eq(reader, target) {
            parent.as_ref().unwrap_or(reader)
        } else {
            reader
        };
        let viewer = outside.lock_irqsave().map(gid);
        let identity = [Extent {
            inside: 0,
            global: 0,
            count: u32::MAX,
        }];
        let mut out = String::new();
        for e in map.0.as_deref().unwrap_or(&identity) {
            let id = viewer.local(e.global).unwrap_or(u32::MAX);
            let _ = writeln!(out, "{:10} {:10} {:10}", e.inside, id, e.count);
        }
        out
    }
    /// Parse and translate a complete write before publishing anything.
    pub(crate) fn write_control(
        target: &Namespace,
        writer: &Namespace,
        cred: &Cred,
        kind: &str,
        data: &[u8],
    ) -> VfsResult<()> {
        use VfsError::{InvalidInput, OperationNotPermitted as Denied};
        let (parent, owner) = {
            let ns = target.lock_irqsave();
            (ns.parent.clone().ok_or(Denied)?, ns.owner_uid)
        };
        let from_parent = Arc::ptr_eq(writer, &parent);
        if !from_parent && !Arc::ptr_eq(writer, target) {
            return Err(Denied);
        }
        let input = core::str::from_utf8(data).map_err(|_| InvalidInput)?;
        if kind == "setgroups" {
            if cred.euid != owner && !(from_parent && cred.has_cap_sys_admin()) {
                return Err(Denied);
            }
            let mut ns = target.lock_irqsave();
            match input.trim() {
                "allow" if !ns.deny_groups => (),
                "deny" if ns.maps[1].empty() => ns.deny_groups = true,
                "allow" | "deny" => return Err(Denied),
                _ => return Err(InvalidInput),
            }
            return Ok(());
        }
        let gid = kind == "gid_map";
        if !target.lock_irqsave().maps[gid as usize].empty() {
            return Err(Denied);
        }
        if input.is_empty() || input.len() >= 4096 {
            return Err(InvalidInput);
        }
        let parent_map = parent.lock_irqsave().map(gid);
        let mut entries: Vec<Extent> = Vec::new();
        for line in input.lines() {
            let mut words = line.split_ascii_whitespace();
            let mut next = || {
                words
                    .next()
                    .ok_or(InvalidInput)?
                    .parse::<u32>()
                    .map_err(|_| InvalidInput)
            };
            let (inside, outside, count) = (next()?, next()?, next()?);
            let end = inside.checked_add(count).ok_or(InvalidInput)?;
            if count == 0
                || outside.checked_add(count).is_none()
                || words.next().is_some()
                || entries.len() >= 340
            {
                return Err(InvalidInput);
            }
            let global = parent_map.range(outside, count).ok_or(Denied)?;
            if entries.iter().any(|e| {
                (inside < e.inside + e.count && e.inside < end)
                    || (global < e.global + e.count && e.global < global + count)
            }) {
                return Err(InvalidInput);
            }
            entries.push(Extent {
                inside,
                global,
                count,
            });
        }
        let privileged = from_parent
            && (parent.lock_irqsave().can_set_local_ids(cred.euid)
                || if gid {
                    cred.has_cap_setgid()
                } else {
                    cred.has_cap_setuid()
                });
        let own = if gid { cred.egid } else { cred.euid };
        if !privileged
            && (owner != cred.euid
                || entries.len() != 1
                || entries[0].count != 1
                || entries[0].global != own)
        {
            return Err(Denied);
        }
        entries.sort_unstable_by_key(|e| e.inside);
        let map = IdMap(Some(entries.into()));
        let mut ns = target.lock_irqsave();
        if !ns.maps[gid as usize].empty() || (gid && !privileged && !ns.deny_groups) {
            return Err(Denied);
        }
        ns.maps[gid as usize] = map;
        Ok(())
    }
}

impl Drop for UserNamespace {
    fn drop(&mut self) {
        if let Some(parent) = &self.parent {
            let mut ns = parent.lock_irqsave();
            if let Some(n) = ns.children.get_mut(&self.owner_uid) {
                *n -= 1;
                if *n == 0 {
                    ns.children.remove(&self.owner_uid);
                }
            }
        }
    }
}
