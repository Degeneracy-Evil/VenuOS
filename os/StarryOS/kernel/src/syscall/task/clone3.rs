use core::mem::{self, MaybeUninit};

use ax_memory_addr::PAGE_SIZE_4K;
use ax_runtime::hal::cpu::user::UserContext;
use bytemuck::AnyBitPattern;

use super::clone::{CloneArgs, CloneFlags};
use crate::{
    StarryError, StarryResult,
    file::{ResolveAtResult, resolve_fd},
    mm::{vm_load, vm_read_slice},
};

/// Structure passed to clone3() system call.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, AnyBitPattern)]
pub struct Clone3Args {
    pub flags: u64,
    pub pidfd: u64,
    pub child_tid: u64,
    pub parent_tid: u64,
    pub exit_signal: u64,
    pub stack: u64,
    pub stack_size: u64,
    pub tls: u64,
    pub set_tid: u64,
    pub set_tid_size: u64,
    pub cgroup: u64,
}

const MIN_CLONE_ARGS_SIZE: usize = core::mem::size_of::<u64>() * 8;

fn clone3_check_extra_bytes(
    current: &crate::task::UserTaskRef,
    args: *const u8,
    size: usize,
) -> StarryResult<()> {
    let base_size = mem::size_of::<Clone3Args>();
    if size <= base_size {
        return Ok(());
    }

    let extra = vm_load(current, args.wrapping_add(base_size), size - base_size)?;
    if extra.iter().any(|byte| *byte != 0) {
        return Err(StarryError::ArgumentListTooLong);
    }
    Ok(())
}

impl TryFrom<Clone3Args> for CloneArgs {
    type Error = crate::StarryError;

    fn try_from(args: Clone3Args) -> StarryResult<Self> {
        if args.set_tid != 0 || args.set_tid_size != 0 {
            warn!("sys_clone3: set_tid/set_tid_size not supported, ignoring");
        }
        let flags = CloneFlags::from_bits(args.flags).ok_or(StarryError::InvalidInput)?;
        if args.exit_signal > 64 || flags.contains(CloneFlags::CLEAR_SIGHAND | CloneFlags::SIGHAND)
        {
            return Err(StarryError::InvalidInput);
        }

        if args.exit_signal > 0 && flags.intersects(CloneFlags::THREAD | CloneFlags::PARENT) {
            return Err(StarryError::InvalidInput);
        }
        if flags.contains(CloneFlags::DETACHED) {
            return Err(StarryError::InvalidInput);
        }

        // clone3 specifies a region, unlike clone's top-of-stack pointer.
        let stack = match (args.stack as usize, args.stack_size as usize) {
            (0, 0) => 0,
            (0, _) | (_, 0) => return Err(StarryError::InvalidInput),
            (base, len) => {
                crate::mm::check_access(base, len).map_err(|_| StarryError::InvalidInput)?;
                base.checked_add(len).ok_or(StarryError::InvalidInput)?
            }
        };

        Ok(CloneArgs {
            flags,
            exit_signal: args.exit_signal,
            stack,
            tls: args.tls as usize,
            parent_tid: args.parent_tid as usize,
            child_tid: args.child_tid as usize,
            pidfd: args.pidfd as usize,
        })
    }
}

pub fn sys_clone3(
    current: &crate::task::UserTaskRef,
    uctx: &UserContext,
    args: *const u8,
    size: usize,
) -> crate::StarryResult<isize> {
    debug!("sys_clone3 <= args: {args:p}, size: {size}");

    if size > PAGE_SIZE_4K {
        return Err(StarryError::ArgumentListTooLong);
    }
    if size < MIN_CLONE_ARGS_SIZE {
        warn!("sys_clone3: size {size} too small, minimum is {MIN_CLONE_ARGS_SIZE}");
        return Err(StarryError::InvalidInput);
    }

    let mut buffer = [0u8; core::mem::size_of::<Clone3Args>()];
    let read_len = size.min(buffer.len());
    // SAFETY: MaybeUninit<T> is compatible with T, and we're filling in the
    // buffer with bytes read from the user
    vm_read_slice(current, args, unsafe {
        mem::transmute::<&mut [u8], &mut [MaybeUninit<u8>]>(&mut buffer[..read_len])
    })
    .map_err(StarryError::from)
    .inspect_err(|error| {
        crate::task::fork_trace::ForkTrace {
            stage: "clone3/args",
            ..Default::default()
        }
        .report(current, uctx, 0, error)
    })?;
    let clone3_args: Clone3Args =
        bytemuck::try_pod_read_unaligned(&buffer).map_err(|_| StarryError::InvalidInput)?;
    clone3_check_extra_bytes(current, args, size).inspect_err(|error| {
        crate::task::fork_trace::ForkTrace {
            stage: "clone3/extra",
            ..Default::default()
        }
        .report(current, uctx, clone3_args.flags, error)
    })?;

    let clone_args = CloneArgs::try_from(clone3_args)?;
    let requested_cgroup = if clone_args.flags.contains(CloneFlags::INTO_CGROUP) {
        if size < mem::size_of::<Clone3Args>() {
            return Err(StarryError::InvalidInput);
        }
        let cgroup_fd = i32::try_from(clone3_args.cgroup).map_err(|_| StarryError::InvalidInput)?;
        let location = match resolve_fd(cgroup_fd)? {
            ResolveAtResult::File(location) => location,
            ResolveAtResult::Other(_) => return Err(StarryError::InvalidInput),
        };
        if location.is_readonly() {
            return Err(StarryError::ReadOnlyFilesystem);
        }
        Some(
            crate::pseudofs::cgroup::node_from_location(&location)
                .ok_or(StarryError::InvalidInput)?,
        )
    } else {
        if clone3_args.cgroup != 0 {
            return Err(StarryError::InvalidInput);
        }
        None
    };
    clone_args.do_clone_in_cgroup(current, uctx, requested_cgroup)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone3_requires_a_complete_user_stack_range() {
        let parse = |stack, stack_size| {
            CloneArgs::try_from(Clone3Args {
                stack,
                stack_size,
                ..Default::default()
            })
        };
        assert_eq!(parse(0, 0).unwrap().stack, 0);
        let base = crate::config::USER_SPACE_BASE as u64 + 4096;
        assert_eq!(parse(base, 4096).unwrap().stack, base as usize + 4096);
        for (stack, len) in [(0, 1), (base, 0), (u64::MAX - 10, 20), (base, u64::MAX)] {
            assert!(matches!(parse(stack, len), Err(StarryError::InvalidInput)));
        }
    }
}
