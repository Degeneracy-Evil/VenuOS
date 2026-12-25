use hashbrown::HashSet;

use super::*;

#[derive(Default)]
pub(super) struct PropagationDestinations {
    shared: bool,
    occupied: bool,
    // The sender index refers to the source (0) or an earlier receiver.
    // Preserve it so each downstream group gets its own immediate master.
    locations: Vec<(Location, usize)>,
}

impl Mountpoint {
    fn relative_path_from_mount_root(location: &Location) -> VfsResult<Vec<String>> {
        let mut components = Vec::new();
        let mut current = location.clone();
        while !current.is_root_of_mount() {
            components.push(current.name().into_owned());
            current = current.parent().ok_or(VfsError::InvalidInput)?;
        }
        components.reverse();
        Ok(components)
    }

    fn has_different_bind_root(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.filesystem_state, &other.filesystem_state)
            && !self.root.ptr_eq(&other.root)
            && self.root.key() != other.root.key()
    }

    pub(super) fn corresponding_child(
        parent: &Arc<Self>,
        source_location: &Location,
    ) -> VfsResult<Option<Arc<Self>>> {
        if parent.has_different_bind_root(source_location.mountpoint()) {
            // A bind of a subdirectory can be a peer of its own parent.
            // Match the backing dentry, never the same name below another root.
            return Ok(parent
                .children
                .lock()
                .get(&source_location.entry.key())
                .cloned());
        }
        let source_path = Self::relative_path_from_mount_root(source_location)?;
        for child in parent.children() {
            let Some(location) = child.location() else {
                continue;
            };
            if Self::relative_path_from_mount_root(&location)? == source_path {
                return Ok(Some(child));
            }
        }
        Ok(None)
    }

    pub(super) fn rebuild_cloned_relations(clones: &[(Arc<Self>, Arc<Self>)]) {
        for (source, cloned) in clones {
            if source.is_shared() {
                cloned.join_shared_group_locked(source);
            }
        }

        // Joining a shared group clears the clone's previous propagation
        // relations. Rebuild slave edges only after every shared clone has
        // joined its group so traversal order cannot remove an attached slave.
        for (source, cloned) in clones {
            if !source.is_slave() {
                continue;
            }
            let masters: Vec<_> = source
                .masters
                .lock()
                .iter()
                .filter_map(Weak::upgrade)
                .collect();
            for master in masters {
                let cloned_master = clones
                    .iter()
                    .find(|(candidate, _)| Arc::ptr_eq(candidate, &master))
                    .map(|(_, clone)| clone)
                    .unwrap_or(&master);
                Self::attach_master_locked(cloned, cloned_master);
            }
        }
    }

    pub fn is_shared(&self) -> bool {
        self.propagation() == PropagationType::Shared
    }

    pub fn is_slave(&self) -> bool {
        self.propagation() == PropagationType::Slave
            || self
                .masters
                .lock()
                .iter()
                .any(|master| master.strong_count() != 0)
    }

    pub fn is_unbindable(&self) -> bool {
        self.propagation() == PropagationType::Unbindable
    }

    fn remove_from_shared_group(self: &Arc<Self>) {
        let peers = Self::prune_relations(&mut self.peers.lock());
        for peer in peers {
            peer.peers.lock().retain(|candidate| {
                candidate
                    .upgrade()
                    .is_some_and(|mountpoint| !Arc::ptr_eq(&mountpoint, self))
            });
        }
        self.peers.lock().clear();
    }

    fn remove_from_masters(self: &Arc<Self>) {
        let masters = Self::prune_relations(&mut self.masters.lock());
        for master in masters {
            master.slaves.lock().retain(|candidate| {
                candidate
                    .upgrade()
                    .is_some_and(|mountpoint| !Arc::ptr_eq(&mountpoint, self))
            });
        }
        self.masters.lock().clear();
    }

    fn remove_slaves(self: &Arc<Self>) {
        let slaves = Self::prune_relations(&mut self.slaves.lock());
        for slave in slaves {
            slave.masters.lock().retain(|candidate| {
                candidate
                    .upgrade()
                    .is_some_and(|mountpoint| !Arc::ptr_eq(&mountpoint, self))
            });
        }
        self.slaves.lock().clear();
    }

    pub(super) fn leave_propagation_relations_locked(self: &Arc<Self>) {
        self.remove_from_shared_group();
        self.remove_from_masters();
        self.remove_slaves();
    }

    fn prune_relations(relations: &mut Vec<Weak<Self>>) -> Vec<Arc<Self>> {
        let mut live = Vec::new();
        relations.retain(|relation| {
            let Some(mountpoint) = relation.upgrade() else {
                return false;
            };
            if live
                .iter()
                .any(|candidate| Arc::ptr_eq(candidate, &mountpoint))
            {
                return false;
            }
            live.push(mountpoint);
            true
        });
        live
    }

    fn add_relation(relations: &mut Vec<Weak<Self>>, mountpoint: &Arc<Self>) {
        let live = Self::prune_relations(relations);
        if !live
            .iter()
            .any(|candidate| Arc::ptr_eq(candidate, mountpoint))
        {
            relations.push(Arc::downgrade(mountpoint));
        }
    }

    fn has_relation(relations: &RawSpinLock<Vec<Weak<Self>>>, mountpoint: &Arc<Self>) -> bool {
        relations
            .lock()
            .iter()
            .filter_map(Weak::upgrade)
            .any(|candidate| Arc::ptr_eq(&candidate, mountpoint))
    }

    fn attach_peer_locked(left: &Arc<Self>, right: &Arc<Self>) {
        if Arc::ptr_eq(left, right) {
            return;
        }
        Self::add_relation(&mut left.peers.lock(), right);
        Self::add_relation(&mut right.peers.lock(), left);
        debug_assert!(Self::has_relation(&left.peers, right));
        debug_assert!(Self::has_relation(&right.peers, left));
    }

    pub(super) fn attach_master_locked(slave: &Arc<Self>, master: &Arc<Self>) {
        Self::add_relation(&mut slave.masters.lock(), master);
        Self::add_relation(&mut master.slaves.lock(), slave);
        debug_assert!(Self::has_relation(&slave.masters, master));
        debug_assert!(Self::has_relation(&master.slaves, slave));
    }

    pub(super) fn set_shared_locked(self: &Arc<Self>) {
        // Shared and slave are independent. Promoting a slave to the
        // leader of a peer group keeps its upstream and downstream edges.
        *self.propagation.lock() = PropagationType::Shared;
        if self.peer_group_id.load(Ordering::Acquire) == 0 {
            self.peer_group_id.store(
                PEER_GROUP_COUNTER.fetch_add(1, Ordering::Relaxed),
                Ordering::Release,
            );
        }
    }

    fn set_private_locked(self: &Arc<Self>) {
        self.leave_propagation_relations_locked();
        *self.propagation.lock() = PropagationType::Private;
        self.peer_group_id.store(0, Ordering::Release);
    }

    fn set_slave_locked(self: &Arc<Self>) {
        let mut masters = Vec::new();
        if self.is_shared() {
            masters.extend(self.peers.lock().iter().filter_map(Weak::upgrade));
        }

        self.remove_from_shared_group();
        if !masters.is_empty() {
            self.remove_from_masters();
        }
        *self.propagation.lock() = PropagationType::Slave;
        self.peer_group_id.store(0, Ordering::Release);
        for master in masters {
            Self::attach_master_locked(self, &master);
        }
    }

    fn set_unbindable_locked(self: &Arc<Self>) {
        self.leave_propagation_relations_locked();
        *self.propagation.lock() = PropagationType::Unbindable;
        self.peer_group_id.store(0, Ordering::Release);
    }

    fn set_propagation_locked(self: &Arc<Self>, propagation: PropagationType) {
        match propagation {
            PropagationType::Private => self.set_private_locked(),
            // Reapplying MS_SHARED must preserve existing peers and slaves.
            PropagationType::Shared if self.is_shared() => {}
            PropagationType::Shared => self.set_shared_locked(),
            PropagationType::Slave => self.set_slave_locked(),
            PropagationType::Unbindable => self.set_unbindable_locked(),
        }
    }

    fn set_propagation_recursive_locked(self: &Arc<Self>, propagation: PropagationType) {
        let mut frontier = vec![self.clone()];
        while let Some(mountpoint) = frontier.pop() {
            mountpoint.set_propagation_locked(propagation);
            frontier.extend(mountpoint.children());
        }
    }

    fn set_propagation(self: &Arc<Self>, propagation: PropagationType, recursive: bool) {
        let _topology = MOUNT_TOPOLOGY_MUTATION.lock();
        if recursive {
            self.set_propagation_recursive_locked(propagation);
        } else {
            self.set_propagation_locked(propagation);
        }
        MOUNT_TOPOLOGY_VERSION.fetch_add(1, Ordering::AcqRel);
    }

    pub fn set_shared(self: &Arc<Self>) {
        self.set_propagation(PropagationType::Shared, false);
    }

    /// Makes this mount and every descendant mount shared.
    pub fn set_shared_recursive(self: &Arc<Self>) {
        self.set_propagation(PropagationType::Shared, true);
    }

    pub fn set_private(self: &Arc<Self>) {
        self.set_propagation(PropagationType::Private, false);
    }

    /// Makes this mount and every descendant mount private.
    pub fn set_private_recursive(self: &Arc<Self>) {
        self.set_propagation(PropagationType::Private, true);
    }

    pub fn set_slave(self: &Arc<Self>) {
        self.set_propagation(PropagationType::Slave, false);
    }

    /// Makes this mount and every descendant mount a slave mount.
    pub fn set_slave_recursive(self: &Arc<Self>) {
        self.set_propagation(PropagationType::Slave, true);
    }

    pub fn set_unbindable(self: &Arc<Self>) {
        self.set_propagation(PropagationType::Unbindable, false);
    }

    /// Makes this mount and every descendant mount unbindable.
    pub fn set_unbindable_recursive(self: &Arc<Self>) {
        self.set_propagation(PropagationType::Unbindable, true);
    }

    pub(super) fn join_shared_group_locked(self: &Arc<Self>, source: &Arc<Self>) {
        let mut group = vec![source.clone()];
        group.extend(Self::prune_relations(&mut source.peers.lock()));

        self.leave_propagation_relations_locked();
        self.set_shared_locked();
        let source_group = source.peer_group_id.load(Ordering::Acquire);
        if source_group != 0 {
            self.peer_group_id.store(source_group, Ordering::Release);
        }
        for member in group {
            Self::attach_peer_locked(self, &member);
        }
    }

    pub fn join_shared_group(self: &Arc<Self>, source: &Arc<Self>) {
        let _topology = MOUNT_TOPOLOGY_MUTATION.lock();
        self.join_shared_group_locked(source);
        MOUNT_TOPOLOGY_VERSION.fetch_add(1, Ordering::AcqRel);
    }

    /// Snapshot receivers under MOUNT_TOPOLOGY_MUTATION, before cloning or
    /// publishing the new mount. A bind can join the receiving peer group.
    /// Walking the live graph while propagating would then also visit every
    /// newly created replica, each of which has a fresh mount ID.
    pub(super) fn propagation_destinations(
        source: &Location,
    ) -> VfsResult<PropagationDestinations> {
        let parent = source.mountpoint();
        let mut destinations = PropagationDestinations {
            shared: parent.is_shared(),
            ..Default::default()
        };
        if !destinations.shared || !source.entry.is_dir() {
            return Ok(destinations);
        }

        let mut visited = HashSet::new();
        visited.insert(parent.mount_id());
        let mut frontier = vec![(parent.clone(), 0)];
        let path = Self::relative_path_from_mount_root(source)?;
        while let Some((sender, index)) = frontier.pop() {
            for receiver in sender.propagation_targets() {
                if !visited.insert(receiver.mount_id()) {
                    continue;
                }
                // Traverse slaves of peers and downstream slave chains even
                // when this particular receiver already has a covering mount.
                let location = if receiver.has_different_bind_root(parent) {
                    if !receiver.root.is_ancestor_of(&source.entry)? {
                        frontier.push((receiver, index));
                        continue;
                    }
                    Location::new(receiver.clone(), source.entry.clone())
                } else {
                    let mut location = receiver.root_location();
                    for component in &path {
                        location = location.lookup_no_follow(component)?;
                    }
                    location
                };
                // Never replace an existing child or store a location owned
                // by another mount in this receiver's children map.
                if !Arc::ptr_eq(location.mountpoint(), &receiver) || location.is_mountpoint() {
                    destinations.occupied = true;
                    frontier.push((receiver, index));
                    continue;
                }
                location.check_is_dir()?;
                destinations.locations.push((location, index));
                frontier.push((receiver, destinations.locations.len()));
            }
        }
        Ok(destinations)
    }

    /// All fallible path lookups precede publication of the original child.
    pub(super) fn propagate_new_child(destinations: PropagationDestinations, child: &Arc<Self>) {
        // A new private mount under a shared parent needs its own peer
        // group even before the first bind or namespace clone creates a peer.
        if !destinations.shared {
            return;
        }
        // A recursive attachment shares the descendants too. Snapshot the
        // entire moved tree before inserting replicas into any of its peers.
        let mut pending = vec![child.clone()];
        while let Some(mount) = pending.pop() {
            if !mount.is_shared() && !mount.is_unbindable() {
                mount.set_shared_locked();
            }
            pending.extend(mount.children());
        }
        // Never unmount a pre-existing layer skipped by this event. Keep
        // the identity through namespace copies and recursive binds, even
        // if a later MS_PRIVATE breaks the shared peer relationships.
        child.propagation_event.store(
            if destinations.occupied {
                child.mount_id()
            } else {
                0
            },
            Ordering::Relaxed,
        );
        if destinations.locations.is_empty() {
            return;
        }
        let mut copies = vec![child.clone()];
        let mut groups = HashMap::new();
        let source_parent = child.location().unwrap().mountpoint;
        groups.insert(source_parent.peer_group_id(), 0);
        for (location, sender) in &destinations.locations {
            let parent = location.mountpoint();
            let group = parent.peer_group_id();
            let peer = groups.get(&group).copied();
            let source = &copies[peer.unwrap_or(*sender)];
            let replica = Self::clone_shallow(source, Some(location.clone()));
            let mut clones = vec![(source.clone(), replica.clone())];
            Self::clone_children_from(source, &replica, false, None, &mut clones);
            if peer.is_some() {
                Self::rebuild_cloned_relations(&clones);
            } else {
                // This is the first copy in a downstream group. Never join
                // the master's peer group or events could travel upstream.
                for (master, slave) in &clones {
                    slave.peer_group_id.store(0, Ordering::Release);
                    *slave.propagation.lock() = PropagationType::Slave;
                    Self::attach_master_locked(slave, master);
                    if parent.is_shared() {
                        slave.set_shared_locked();
                    }
                }
                if parent.is_shared() {
                    groups.insert(group, copies.len());
                }
            }
            copies.push(replica);
        }
        for ((location, _), replica) in destinations
            .locations
            .into_iter()
            .zip(copies.into_iter().skip(1))
        {
            let previous = location
                .mountpoint
                .children
                .lock()
                .insert(location.entry.key(), replica);
            debug_assert!(previous.is_none());
        }
    }

    pub(super) fn propagation_targets(self: &Arc<Self>) -> Vec<Arc<Self>> {
        let mut targets: Vec<_> = self.peers.lock().iter().filter_map(Weak::upgrade).collect();
        targets.extend(self.slaves.lock().iter().filter_map(Weak::upgrade));
        targets
    }
}
