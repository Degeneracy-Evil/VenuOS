//! Capture the failing clone path without allocating or logging while MM,
//! task-table or scheduler locks are held. One stack-local record per call.
use core::sync::atomic::{AtomicUsize, Ordering};

use ax_runtime::hal::cpu::user::UserContext;
use ax_std::os::arceos::task::thread::TaskError;

use super::UserTaskRef;
use crate::{Errno, StarryError};

#[derive(Default)]
pub(crate) struct ForkTrace {
    pub stage: &'static str,
    pub task_error: Option<TaskError>,
    pub mm: u64,
    pub vma: usize,
}

impl ForkTrace {
    #[cold]
    pub(crate) fn report(
        &self,
        task: &UserTaskRef,
        ctx: &UserContext,
        flags: u64,
        error: &StarryError,
    ) {
        if error.linux_errno() != Errno::EFAULT {
            return;
        }
        // Intentional invalid user pointers must not suppress kernel failures.
        static USER: AtomicUsize = AtomicUsize::new(0);
        static INTERNAL: AtomicUsize = AtomicUsize::new(0);
        let counter = match self.stage {
            "clone3/args" | "clone3/extra" | "pidfd/copyout" => &USER,
            _ => &INTERNAL,
        };
        let n = counter.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        if n > 8 && !n.is_power_of_two() {
            return;
        }
        let thread = task.as_thread();
        warn!(
            "fork EFAULT #{n} pid={} tid={} task={} pc={:#x} sp={:#x} flags={flags:#x} \
             path=clone/{} mm={} vma={:#x} error={error:?} task_error={:?}",
            thread.proc_data.proc.pid_number().get(),
            thread.tid_number().get(),
            task.id().as_u64(),
            ctx.ip(),
            ctx.sp(),
            self.stage,
            self.mm,
            self.vma,
            self.task_error
        );
    }
}
