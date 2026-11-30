//! QEMU-owned, per-vCPU inline counters. No cached pointers into resizable storage.

use std::{mem::size_of, ptr::NonNull};

use anyhow::Context;

use super::ffi;

pub(super) struct ExecutionGate {
    scoreboard: NonNull<ffi::Scoreboard>,
}

impl ExecutionGate {
    pub(super) fn new() -> anyhow::Result<Self> {
        // SAFETY: one initialized u64 slot per vCPU; QEMU owns storage and
        // expands it before publishing a new CPU. No entry pointer is retained.
        let scoreboard = NonNull::new(unsafe { ffi::qemu_plugin_scoreboard_new(size_of::<u64>()) })
            .context("allocate qperf scoreboard")?;
        Ok(Self { scoreboard })
    }

    pub(super) fn counter(&self) -> ffi::U64Entry {
        ffi::U64Entry {
            score: self.scoreboard.as_ptr(),
            offset: 0,
        }
    }

    /// # Safety
    /// Call only on the executing vCPU's callback, for that vCPU's index.
    pub(super) unsafe fn reset(&self, cpu: u32) {
        // SAFETY: the callback owns this CPU's slot. The API resolves the
        // current storage address, including any completed scoreboard resize.
        unsafe { ffi::qemu_plugin_u64_set(self.counter(), cpu, 0) };
    }

    /// # Safety
    /// All vCPUs must have stopped before summing their non-atomic counters.
    pub(super) unsafe fn executions(&self) -> u64 {
        // SAFETY: the atexit caller guarantees execution has stopped.
        unsafe { ffi::qemu_plugin_u64_sum(self.counter()) }
    }
}

// SAFETY: QEMU serializes scoreboard resizing with execution. Each execution
// callback touches only its own vCPU slot; totals are read after all CPUs stop.
// Arc ownership retains the scoreboard for every translated site until flush
// or atexit. No Rust references into QEMU's resizable allocation are created.
unsafe impl Send for ExecutionGate {}
// SAFETY: shared access uses the same QEMU-controlled, CPU-disjoint contract.
unsafe impl Sync for ExecutionGate {}

impl Drop for ExecutionGate {
    fn drop(&mut self) {
        // SAFETY: the final Arc drops only after QEMU has stopped executing
        // sites, or on installation failure before any callback is published.
        unsafe { ffi::qemu_plugin_scoreboard_free(self.scoreboard.as_ptr()) };
    }
}
