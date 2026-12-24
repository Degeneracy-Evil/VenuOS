//! Advisory file leases are attached to an open file description, so
//! duplicating the descriptor must not count as a second open.
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};

use axfs_ng_vfs::{FilesystemOps, Location, VfsError, VfsResult};

use crate::os::sync::Mutex;

type Key = (usize, u64);
type Notify = Arc<dyn Fn() + Send + Sync>;

/// A read lease excludes writers. A write lease requires exclusive access.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LeaseKind {
    Read,
    Write,
}

struct Holder {
    id: u64,
    kind: LeaseKind,
    notify: Notify,
}

#[derive(Default)]
struct Opens {
    total: usize,
    writers: usize,
    holders: Vec<Holder>,
}

static OPEN: Mutex<BTreeMap<Key, Opens>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

pub(super) struct Description {
    key: Key,
    id: u64,
    writable: bool,
}

impl Description {
    pub(super) fn open(
        loc: &Location,
        writable: bool,
        truncate: bool,
        nonblock: bool,
    ) -> VfsResult<Self> {
        let key = (
            loc.filesystem() as *const dyn FilesystemOps as *const () as usize,
            loc.inode(),
        );
        Self::admit(key, writable, truncate, nonblock)
    }

    fn admit(key: Key, writable: bool, truncate: bool, nonblock: bool) -> VfsResult<Self> {
        let mut notify = Vec::new();
        let mut table = OPEN.lock();
        let state = table.entry(key).or_default();
        // Break at admission, before a truncating open can change the file.
        // There is no deferred lease-break timer. Writers revoke all leases,
        // while readers downgrade exclusive leases. Do not call into the
        // signal subsystem under the inode registry lock.
        if !state.holders.is_empty() {
            notify
                .try_reserve(state.holders.len())
                .map_err(|_| VfsError::NoMemory)?;
            if writable || truncate {
                notify.extend(state.holders.drain(..).map(|h| h.notify));
            } else {
                for h in &mut state.holders {
                    if h.kind == LeaseKind::Write {
                        h.kind = LeaseKind::Read;
                        notify.push(h.notify.clone());
                    }
                }
            }
        }
        let blocked = nonblock && !notify.is_empty();
        if !blocked {
            state.total += 1;
            state.writers += usize::from(writable);
        }
        drop(table);
        for send in notify {
            send();
        }
        if blocked {
            return Err(VfsError::WouldBlock);
        }
        Ok(Self {
            key,
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            writable,
        })
    }

    pub(super) fn get(&self) -> Option<LeaseKind> {
        OPEN.lock()
            .get(&self.key)?
            .holders
            .iter()
            .find(|h| h.id == self.id)
            .map(|h| h.kind)
    }

    pub(super) fn set(&self, lease: Option<(LeaseKind, Notify)>) -> VfsResult<()> {
        let mut table = OPEN.lock();
        let state = table
            .get_mut(&self.key)
            .expect("registered file description");
        let existing = state.holders.iter().position(|h| h.id == self.id);
        let old = if let Some((kind, notify)) = lease {
            match kind {
                LeaseKind::Read if state.writers != 0 => return Err(VfsError::WouldBlock),
                LeaseKind::Write if state.total != 1 => return Err(VfsError::WouldBlock),
                _ => {}
            }
            let new = Holder {
                id: self.id,
                kind,
                notify,
            };
            if let Some(i) = existing {
                Some(core::mem::replace(&mut state.holders[i], new))
            } else {
                state
                    .holders
                    .try_reserve(1)
                    .map_err(|_| VfsError::NoMemory)?;
                state.holders.push(new);
                None
            }
        } else {
            Some(
                state
                    .holders
                    .swap_remove(existing.ok_or(VfsError::WouldBlock)?),
            )
        };
        drop(table);
        drop(old);
        Ok(())
    }
}

impl Drop for Description {
    fn drop(&mut self) {
        let mut table = OPEN.lock();
        let state = table
            .get_mut(&self.key)
            .expect("registered file description");
        state.total -= 1;
        state.writers -= usize::from(self.writable);
        let old = state
            .holders
            .iter()
            .position(|h| h.id == self.id)
            .map(|i| state.holders.swap_remove(i));
        if state.total == 0 {
            table.remove(&self.key);
        }
        drop(table);
        drop(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn breaks_and_counts_independent_opens() {
        let key = (0, 133);
        let events = Arc::new(AtomicU64::new(0));
        let notify: Notify = {
            let events = events.clone();
            Arc::new(move || {
                events.fetch_add(1, Ordering::Relaxed);
            })
        };
        let first = Description::admit(key, false, false, false).unwrap();
        first.set(Some((LeaseKind::Write, notify.clone()))).unwrap();
        let other = Description::admit(key, false, false, false).unwrap();
        assert_eq!(first.get(), Some(LeaseKind::Read));
        assert!(first.set(Some((LeaseKind::Write, notify.clone()))).is_err());
        other.set(Some((LeaseKind::Read, notify.clone()))).unwrap();
        assert!(matches!(
            Description::admit(key, true, false, true),
            Err(VfsError::WouldBlock)
        ));
        assert_eq!(events.load(Ordering::Relaxed), 3);
        assert_eq!(first.get(), None);
        let writer = Description::admit(key, true, false, false).unwrap();
        assert!(first.set(Some((LeaseKind::Read, notify.clone()))).is_err());
        drop(writer);
        first.set(Some((LeaseKind::Read, notify))).unwrap();
        drop((first, other));
        assert!(!OPEN.lock().contains_key(&key));
    }
}
