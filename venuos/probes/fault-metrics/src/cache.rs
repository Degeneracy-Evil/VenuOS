//! Call-site attribution for a page-cache mutex guard.
use core::{
    ops::{Deref, DerefMut},
    panic::Location,
};

use super::{FileIdentity, Stage, Timer};

/// A cache identity tied to the device and inode observed at publication.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct CachePublication {
    pub device: u64,
    pub inode: u64,
}

/// Records only successful acquisitions. Releasing the guard precedes aggregation.
pub struct CacheGuard<G> {
    guard: Option<G>,
    measurement: Option<Measurement>,
}

struct Measurement {
    timer: Timer,
    acquired_ns: u64,
    key: u64,
    site: &'static Location<'static>,
    publication: Option<CachePublication>,
}

impl<G> CacheGuard<G> {
    /// Preserves the supplied lock operation, including failed try-locks.
    #[track_caller]
    pub fn acquire(
        key: u64,
        publication: Option<CachePublication>,
        lock: impl FnOnce() -> Option<G>,
    ) -> Option<Self> {
        let timer = Timer::start();
        let guard = lock()?;
        let site = Location::caller();
        let measurement = timer.map(|timer| Measurement {
            acquired_ns: (timer.clock)(),
            timer,
            key,
            site,
            publication,
        });
        Some(Self {
            guard: Some(guard),
            measurement,
        })
    }
}

impl<G: Deref> Deref for CacheGuard<G> {
    type Target = G::Target;

    fn deref(&self) -> &Self::Target {
        self.guard.as_ref().expect("guard is live until drop")
    }
}

impl<G: DerefMut> DerefMut for CacheGuard<G> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.guard.as_mut().expect("guard is live until drop")
    }
}

impl<G> Drop for CacheGuard<G> {
    fn drop(&mut self) {
        let Some(measurement) = self.measurement.take() else {
            return;
        };
        let end_ns = (measurement.timer.clock)();
        drop(self.guard.take());
        measurement.record(end_ns);
    }
}

impl Measurement {
    fn record(self, end_ns: u64) {
        let wait_ns = self.acquired_ns.saturating_sub(self.timer.start_ns);
        let hold_ns = end_ns.saturating_sub(self.acquired_ns);
        self.timer.record(self.key, end_ns, |shard| {
            shard.holders.record(self.key, self.site, hold_ns);
            if let Some(publication) = self.publication {
                shard.stages[Stage::CachePublishWait as usize].record(wait_ns);
                shard.stages[Stage::CachePublishHold as usize].record(hold_ns);
                shard.record_file(
                    FileIdentity {
                        id: self.key,
                        publication,
                    },
                    wait_ns,
                    hold_ns,
                );
            }
        });
    }
}
