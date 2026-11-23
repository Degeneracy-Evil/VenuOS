//! Safe, task-bound user execution boundary.

use core::{
    marker::PhantomData,
    ops::{Deref, DerefMut},
};

use ax_hal::cpu::user::{ReturnReason, UserContext};
use ax_task::{runtime::RuntimeStatus, thread::TaskError};

use super::{
    context::{RuntimeUserBinding, bind_current_user_context},
    runtime_status_error, with_current_cpu_pin,
};

/// A user register image bound to the scheduler execution context that owns it.
///
/// The wrapper is deliberately neither `Send` nor `Sync`: a saved register
/// image may move only through the scheduler's architecture context, while the
/// live execution capability stays in the current task.
///
/// ```compile_fail
/// fn require_send<T: Send>() {}
/// require_send::<ax_runtime::thread::UserExecutionContext>();
/// ```
pub struct UserExecutionContext {
    registers: UserContext,
    binding: RuntimeUserBinding,
    #[cfg(all(target_arch = "riscv64", feature = "riscv-published-icache"))]
    instruction_cache: Option<ax_hal::cache::published_user::UserInstructionCache>,
    _not_send_or_sync: PhantomData<*mut ()>,
}

impl UserExecutionContext {
    /// Binds a saved user register image to the current scheduler context.
    ///
    /// # Errors
    ///
    /// Returns [`TaskError::UnsafeContext`] before switch-tail completion or
    /// while an IRQ/preemption scope is active, and a runtime error when the
    /// current task does not own a published user address space.
    pub fn bind(registers: UserContext) -> Result<Self, TaskError> {
        if crate::guard::validate_schedule_context(
            ax_task::runtime::switch::RuntimeScheduleOrigin::Preempt,
        ) != RuntimeStatus::Success
        {
            return Err(TaskError::UnsafeContext);
        }

        let irq = crate::task::sync::IrqSaveGuard::new();
        let selected_address_space = ax_task::runtime::resource::current_address_space_handle()?;
        let binding = unsafe {
            // SAFETY: `irq` prevents migration and owns the current CPU for
            // both the runtime-context and active-mm observations.
            with_current_cpu_pin(|pin| {
                let binding = bind_current_user_context(pin)?;
                super::address_space::validate_current_user_address_space(
                    pin,
                    selected_address_space,
                )?;
                Ok::<_, RuntimeStatus>(binding)
            })
        }
        .map_err(runtime_status_error)?;
        drop(irq);

        Ok(Self {
            registers,
            binding,
            #[cfg(all(target_arch = "riscv64", feature = "riscv-published-icache"))]
            instruction_cache: None,
            _not_send_or_sync: PhantomData,
        })
    }

    /// Binds a user image whose OS maintains executable-content publication.
    ///
    /// # Safety
    ///
    /// Throughout this context's lifetime, all kernel executable-content
    /// publications, including executable PTEs and debugger writes, must complete the HAL's
    /// `published_user::synchronize` protocol before user execution can observe
    /// them. Explicit LOCAL flushes must use `synchronize_local`. Ordinary user
    /// self-modification and ordinary writes into user buffers retain the Linux
    /// user-space synchronization contract before executing those bytes.
    #[cfg(all(target_arch = "riscv64", feature = "riscv-published-icache"))]
    pub unsafe fn bind_with_published_instructions(
        registers: UserContext,
    ) -> Result<Self, TaskError> {
        let mut context = Self::bind(registers)?;
        ax_hal::cache::published_user::synchronize();
        context.instruction_cache =
            Some(ax_hal::cache::published_user::UserInstructionCache::new());
        Ok(context)
    }

    /// Drains scheduler work, validates the current task/mm/root transaction,
    /// and enters userspace without an intervening safe-code window.
    ///
    /// This method returns after a syscall, exception, page fault, or hardware
    /// interrupt restores the kernel continuation.
    pub fn enter(&mut self) -> Result<ReturnReason, TaskError> {
        if !self.registers.has_interruptible_user_return_mode() {
            return Err(TaskError::UnsafeContext);
        }
        crate::guard::prepare_user_return()?;
        self.binding.prepare_user_fp_return();
        Ok(PreparedUserEntry {
            registers: &mut self.registers,
            #[cfg(all(target_arch = "riscv64", feature = "riscv-published-icache"))]
            instruction_cache: self.instruction_cache.as_mut(),
            _not_send_or_sync: PhantomData,
        }
        .enter())
    }

    /// Refreshes the bound address-space generation after an `execve`-style
    /// syscall replaced the current task's logical `mm`.
    #[doc(hidden)]
    pub fn refresh_address_space(&mut self) -> Result<(), TaskError> {
        let _irq = crate::task::sync::IrqSaveGuard::new();
        let selected_address_space = ax_task::runtime::resource::current_address_space_handle()?;
        unsafe {
            // SAFETY: `irq` prevents migration while the scheduler-selected
            // address space and active hardware root are sampled together.
            with_current_cpu_pin(|pin| {
                super::address_space::validate_current_user_address_space(
                    pin,
                    selected_address_space,
                )
            })
        }
        .map_err(runtime_status_error)?;
        #[cfg(all(target_arch = "riscv64", feature = "riscv-published-icache"))]
        if self.instruction_cache.is_some() {
            ax_hal::cache::published_user::synchronize();
        }
        Ok(())
    }
}

impl Deref for UserExecutionContext {
    type Target = UserContext;

    fn deref(&self) -> &Self::Target {
        &self.registers
    }
}

impl DerefMut for UserExecutionContext {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.registers
    }
}

/// One non-replayable borrow spanning final validation and raw user entry.
#[must_use = "prepared user entry must be consumed immediately"]
struct PreparedUserEntry<'entry> {
    registers: &'entry mut UserContext,
    #[cfg(all(target_arch = "riscv64", feature = "riscv-published-icache"))]
    instruction_cache: Option<&'entry mut ax_hal::cache::published_user::UserInstructionCache>,
    _not_send_or_sync: PhantomData<*mut ()>,
}

impl PreparedUserEntry<'_> {
    fn enter(self) -> ReturnReason {
        #[cfg(all(target_arch = "riscv64", feature = "riscv-published-icache"))]
        if let Some(instruction_cache) = self.instruction_cache {
            // SAFETY: private construction follows the final IRQ-off checks.
            // The nonescaping CPU pin ends before raw entry, which may later
            // dispatch an IRQ and resume this continuation on another CPU.
            unsafe {
                with_current_cpu_pin(|pin| {
                    let _ = instruction_cache.prepare(pin);
                });
                // The unsafe binding supplies executable publication, and the
                // observation above covers this task's destination hart.
                return self.registers.run_unchecked_after_instruction_sync();
            }
        }
        // SAFETY: construction is private and immediately follows the complete
        // runtime validation while local IRQs remain disabled. Consuming self
        // prevents replay or code insertion through a public guard API.
        unsafe { self.registers.run_unchecked() }
    }
}
