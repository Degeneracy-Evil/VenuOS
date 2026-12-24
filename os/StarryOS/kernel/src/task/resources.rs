//! Resource limits.

use core::ops::{Index, IndexMut};

use linux_raw_sys::general::{
    RLIM_NLIMITS, RLIMIT_CORE, RLIMIT_CPU, RLIMIT_DATA, RLIMIT_FSIZE, RLIMIT_MEMLOCK,
    RLIMIT_MSGQUEUE, RLIMIT_NOFILE, RLIMIT_RTTIME, RLIMIT_SIGPENDING, RLIMIT_STACK,
};

/// The maximum number of open files
pub const AX_FILE_LIMIT: usize = 1024;

/// Default (and hard) `RLIMIT_MSGQUEUE`: the per-user byte ceiling on POSIX
/// message queues, matching Linux `MQ_BYTES_MAX` (`include/uapi/linux/mqueue.h`,
/// 819200) as seeded by `INIT_RLIMITS`.
pub const MQ_BYTES_MAX: u64 = 819200;

/// Linux `MLOCK_LIMIT` from `include/uapi/linux/resource.h`.
pub const MLOCK_LIMIT: u64 = 8 * 1024 * 1024;

/// The limit for a specific resource
#[derive(Clone, Copy, Default)]
pub struct Rlimit {
    /// The current limit for the resource (soft)
    pub current: u64,
    /// The maximum limit for the resource (hard)
    pub max: u64,
}

impl Rlimit {
    /// Creates a new `Rlimit` with the specified soft and hard limits.
    pub fn new(soft: u64, hard: u64) -> Self {
        Self {
            current: soft,
            max: hard,
        }
    }
}

impl From<u64> for Rlimit {
    fn from(value: u64) -> Self {
        Self {
            current: value,
            max: value,
        }
    }
}

/// Seeds PID 1's NPROC from the RAM ranges made available to the boot allocator.
pub(crate) fn initial_nproc_limit() -> Rlimit {
    use ax_runtime::hal::mem::{MemRegionFlags, memory_regions};
    use linux_raw_sys::general::FUTEX_TID_MASK;

    let boot_free_bytes: usize = memory_regions()
        .filter(|region| region.flags.contains(MemRegionFlags::FREE))
        .map(|region| region.size)
        .sum();
    // Linux fork_init budgets one eighth of RAM for thread stacks, bounds
    // max_threads to [20, FUTEX_TID_MASK], then assigns half to RLIMIT_NPROC.
    let threads = boot_free_bytes / (8 * crate::config::KERNEL_STACK_SIZE);
    let max_threads = threads.clamp(20, FUTEX_TID_MASK as usize);
    Rlimit::from((max_threads / 2) as u64)
}

/// Process resource limits
#[derive(Clone, Copy)]
pub struct Rlimits([Rlimit; RLIM_NLIMITS as usize]);

impl Default for Rlimits {
    fn default() -> Self {
        let mut result = Self(Default::default());
        // Match the Linux default (8 MiB) so applications like PostgreSQL
        // that compute safe recursion/stack-depth limits from getrlimit
        // get a consistent answer. USER_STACK_SIZE is kept in sync so the
        // advertised limit matches the mapped stack VMA.
        result[RLIMIT_STACK] = (crate::config::USER_STACK_SIZE as u64).into();
        result[RLIMIT_NOFILE] = (AX_FILE_LIMIT as u64).into();
        result[RLIMIT_SIGPENDING] = Rlimit::from(4096);
        // Allow a two-page crash snapshot. A zero soft limit disables it.
        result[RLIMIT_CORE] = Rlimit::new(8192, u64::MAX);
        // Linux starts with unrestricted regular-file growth.
        result[RLIMIT_CPU] = Rlimit::from(u64::MAX);
        result[RLIMIT_FSIZE] = Rlimit::from(u64::MAX);
        // Linux default: RLIMIT_DATA is unlimited
        result[RLIMIT_DATA] = Rlimit::new(u64::MAX, u64::MAX);
        result[RLIMIT_MEMLOCK] = Rlimit::new(MLOCK_LIMIT, MLOCK_LIMIT);
        // Linux INIT_RLIMITS seeds the per-user POSIX message-queue ceiling.
        result[RLIMIT_MSGQUEUE] = Rlimit::new(MQ_BYTES_MAX, MQ_BYTES_MAX);
        // Linux default: no per-thread realtime CPU watchdog is armed.
        result[RLIMIT_RTTIME] = Rlimit::new(u64::MAX, u64::MAX);
        result
    }
}

impl Index<u32> for Rlimits {
    type Output = Rlimit;

    fn index(&self, index: u32) -> &Self::Output {
        &self.0[index as usize]
    }
}

impl IndexMut<u32> for Rlimits {
    fn index_mut(&mut self, index: u32) -> &mut Self::Output {
        &mut self.0[index as usize]
    }
}

#[cfg(all(test, not(axtest)))]
fn resource_limit_defaults_hold_for_test() -> bool {
    let mut limits = Rlimits::default();
    limits[RLIMIT_NOFILE] = Rlimit::new(7, 9);

    limits[RLIMIT_STACK].current == crate::config::USER_STACK_SIZE as u64
        && limits[RLIMIT_STACK].max == crate::config::USER_STACK_SIZE as u64
        && limits[RLIMIT_CORE].current == 8192
        && limits[RLIMIT_CORE].max == u64::MAX
        && limits[RLIMIT_CPU].current == u64::MAX
        && limits[RLIMIT_CPU].max == u64::MAX
        && limits[RLIMIT_FSIZE].current == u64::MAX
        && limits[RLIMIT_FSIZE].max == u64::MAX
        && limits[RLIMIT_DATA].current == u64::MAX
        && limits[RLIMIT_DATA].max == u64::MAX
        && limits[RLIMIT_MEMLOCK].current == MLOCK_LIMIT
        && limits[RLIMIT_MEMLOCK].max == MLOCK_LIMIT
        && limits[RLIMIT_NOFILE].current == 7
        && limits[RLIMIT_NOFILE].max == 9
        && Rlimit::from(11).current == 11
        && Rlimit::from(11).max == 11
}

#[cfg(all(test, not(axtest)))]
mod tests {
    #[test]
    fn resource_limit_defaults_hold() {
        assert!(super::resource_limit_defaults_hold_for_test());
    }
}
