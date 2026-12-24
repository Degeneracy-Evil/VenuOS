//! A time namespace shifts user-visible timestamps. Scheduler deadlines and
//! accounting stay on the system clocks, including across setns and exec.
use alloc::{format, string::String, sync::Arc};
use core::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use axfs_ng_vfs::{VfsError, VfsResult};
use linux_raw_sys::general::{
    CLOCK_BOOTTIME, CLOCK_BOOTTIME_ALARM, CLOCK_MONOTONIC, CLOCK_MONOTONIC_COARSE,
    CLOCK_MONOTONIC_RAW,
};

use crate::sync::RawSpinLock;

const SECOND: i64 = 1_000_000_000;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(super) static ROOT_TIME_NS: ax_lazyinit::LazyLock<Arc<TimeNamespace>> =
    ax_lazyinit::LazyLock::new(|| TimeNamespace::new(TimeOffsets::default(), true));

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) struct TimeOffsets {
    monotonic: i64,
    boottime: i64,
}

impl TimeOffsets {
    fn offset(self, clock: u32) -> i64 {
        match clock {
            CLOCK_MONOTONIC | CLOCK_MONOTONIC_COARSE | CLOCK_MONOTONIC_RAW => self.monotonic,
            CLOCK_BOOTTIME | CLOCK_BOOTTIME_ALARM => self.boottime,
            _ => 0,
        }
    }

    fn shift(value: Duration, nanos: i64) -> Duration {
        let delta = Duration::from_nanos(nanos.unsigned_abs());
        if nanos < 0 {
            value.saturating_sub(delta)
        } else {
            value.saturating_add(delta)
        }
    }

    pub(crate) fn visible(self, clock: u32, now: Duration) -> Duration {
        Self::shift(now, self.offset(clock))
    }

    pub(crate) fn deadline(self, clock: u32, absolute: Duration) -> Duration {
        Self::shift(absolute, -self.offset(clock))
    }

    pub(crate) fn render(self) -> String {
        format!(
            "monotonic {:>12} {:>9}\nboottime  {:>12} {:>9}\n",
            self.monotonic.div_euclid(SECOND),
            self.monotonic.rem_euclid(SECOND),
            self.boottime.div_euclid(SECOND),
            self.boottime.rem_euclid(SECOND)
        )
    }
}

struct State {
    offsets: TimeOffsets,
    frozen: bool,
}

pub struct TimeNamespace {
    pub(crate) owner: super::user::Namespace,
    pub(crate) id: u64,
    state: RawSpinLock<State>,
}

impl TimeNamespace {
    fn new(offsets: TimeOffsets, frozen: bool) -> Arc<Self> {
        Arc::new(Self {
            owner: super::ROOT_USER_NS.clone(),
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            state: RawSpinLock::new(State { offsets, frozen }),
        })
    }

    pub(super) fn copy_for_children(&self, owner: super::user::Namespace) -> Arc<Self> {
        let mut child = Self::new(self.offsets(), false);
        Arc::get_mut(&mut child).unwrap().owner = owner;
        child
    }

    pub(crate) fn offsets(&self) -> TimeOffsets {
        self.state.lock_irqsave().offsets
    }

    pub(crate) fn freeze(&self) {
        self.state.lock_irqsave().frozen = true;
    }

    /// Validate both lines before publishing either change. Serialize the
    /// read-modify-write with the first child entering this namespace.
    pub(crate) fn write(&self, data: &[u8], now: Duration) -> VfsResult {
        let text = core::str::from_utf8(data).map_err(|_| VfsError::InvalidInput)?;
        if text.is_empty() || text.len() >= 4096 {
            return Err(VfsError::InvalidInput);
        }
        let mut changes = [None; 2];
        for (i, line) in text.lines().enumerate() {
            if i >= 2 {
                return Err(VfsError::InvalidInput);
            }
            let mut fields = line.split_ascii_whitespace();
            let slot = match fields.next() {
                Some("monotonic" | "1") => 0,
                Some("boottime" | "7") => 1,
                _ => return Err(VfsError::InvalidInput),
            };
            let mut number = || {
                fields
                    .next()
                    .and_then(|s| s.parse::<i64>().ok())
                    .ok_or(VfsError::InvalidInput)
            };
            let sec = number()?;
            let nsec = number()?;
            if fields.next().is_some() || !(0..SECOND).contains(&nsec) {
                return Err(VfsError::InvalidInput);
            }
            let delta = i128::from(sec) * i128::from(SECOND) + i128::from(nsec);
            let shifted = now.as_nanos() as i128 + delta;
            if !(0..=i128::from(i64::MAX / 2)).contains(&shifted)
                || sec.unsigned_abs() > (i64::MAX / SECOND) as u64
            {
                return Err(VfsError::OutOfRange);
            }
            changes[slot] = Some(delta as i64);
        }
        let mut state = self.state.lock_irqsave();
        if state.frozen {
            return Err(VfsError::PermissionDenied);
        }
        if let Some(value) = changes[0] {
            state.offsets.monotonic = value;
        }
        if let Some(value) = changes[1] {
            state.offsets.boottime = value;
        }
        Ok(())
    }
}

#[cfg(all(test, not(axtest)))]
mod tests {
    use super::*;

    #[test]
    fn offsets_are_atomic_normalized_and_frozen_on_entry() {
        let ns = ROOT_TIME_NS.copy_for_children(crate::namespace::ROOT_USER_NS.clone());
        let now = Duration::from_secs(5);
        assert_eq!(
            ns.write(b"1 10 0\n7 1 -1", now),
            Err(VfsError::InvalidInput)
        );
        assert_eq!(ns.offsets(), TimeOffsets::default());
        assert_eq!(ns.write(b"1 -6 0", now), Err(VfsError::OutOfRange));
        assert_eq!(ns.write(b"1 9223372036 0", now), Err(VfsError::OutOfRange));
        ns.write(b"monotonic -1 100000000\n7 10 0\n", now).unwrap();
        ns.freeze();
        let offsets = ns.offsets();
        assert_eq!(
            offsets.visible(CLOCK_MONOTONIC_RAW, now),
            Duration::from_millis(4100)
        );
        assert_eq!(
            offsets.visible(CLOCK_BOOTTIME, now),
            Duration::from_secs(15)
        );
        for clock in [CLOCK_MONOTONIC, CLOCK_BOOTTIME, 0] {
            assert_eq!(offsets.deadline(clock, offsets.visible(clock, now)), now);
        }
        assert_eq!(ns.write(b"1 2 0", now), Err(VfsError::PermissionDenied));
        let child = ns.copy_for_children(crate::namespace::ROOT_USER_NS.clone());
        child.write(b"boottime 0 0", now).unwrap();
        assert_eq!(ns.offsets(), offsets);
        assert_eq!(child.offsets().monotonic, offsets.monotonic);
    }
}
