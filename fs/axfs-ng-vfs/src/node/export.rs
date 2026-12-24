//! Volatile export handles. A handle never keeps an unlinked inode or an
//! unmounted filesystem alive. Its generation expires with the entry state.

use alloc::{collections::BTreeMap, sync::Arc};
use core::sync::atomic::{AtomicU64, Ordering};

use crate::{DirEntry, FilesystemId, Location, Mountpoint, RawSpinLock, WeakDirEntry};

static NEXT: AtomicU64 = AtomicU64::new(1);
static EXPORTS: RawSpinLock<BTreeMap<u64, (FilesystemId, WeakDirEntry)>> =
    RawSpinLock::new(BTreeMap::new());

pub(super) struct Export(u64);

impl Drop for Export {
    fn drop(&mut self) {
        EXPORTS.lock().remove(&self.0);
    }
}

impl Export {
    pub(super) fn rebind(&self, entry: &DirEntry) {
        if let Some((_, weak)) = EXPORTS.lock().get_mut(&self.0) {
            *weak = entry.downgrade();
        }
    }
}

impl Location {
    /// Allocate one generation for the lifetime of this cached inode.
    pub fn export_generation(&self) -> u64 {
        let filesystem = self.mountpoint().filesystem_id();
        let mut data = self.entry().user_data();
        let export = data.get_or_insert_with(|| {
            let generation = NEXT.fetch_add(1, Ordering::Relaxed);
            EXPORTS
                .lock()
                .insert(generation, (filesystem, self.entry().downgrade()));
            Export(generation)
        });
        export.0
    }

    /// Decode only in the original superblock and within the supplied mount.
    /// Inode numbers alone are unsafe because the filesystem can reuse them.
    pub fn from_export(mount: &Arc<Mountpoint>, generation: u64, inode: u64) -> Option<Self> {
        let (filesystem, weak) = EXPORTS.lock().get(&generation).cloned()?;
        if filesystem != mount.filesystem_id() {
            return None;
        }
        let entry = weak.upgrade()?;
        if entry.inode() != inode || !mount.root_location().entry().is_ancestor_of(&entry).ok()? {
            return None;
        }
        let loc = Self::new(mount.clone(), entry);
        if loc.metadata().ok()?.nlink == 0 {
            return None;
        }
        Some(loc)
    }
}
