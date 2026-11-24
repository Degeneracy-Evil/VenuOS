use crate::sync::context::{ContextBackend, enter_preempt_irqsave, exit_preempt_irqsave};

pub(super) const CONTEXT_RAW: u8 = 0;
pub(super) const CONTEXT_PREEMPT: u8 = 1;
pub(super) const CONTEXT_IRQSAVE: u8 = 2;
pub(super) const CONTEXT_PREEMPT_IRQSAVE: u8 = 3;

/// Runtime callbacks used by the external synchronization provider.
#[derive(Clone, Copy)]
pub struct ContextOperations {
    /// Optional paired acquire using this provider's same preemption/IRQ tokens.
    /// The provider may save IRQs before entering preemption exclusion, but must
    /// unwind partial acquisition itself. Release always restores IRQs first.
    /// `None` retains the separate preemption-then-IRQ acquire protocol.
    pub preempt_irqsave_enter: Option<fn() -> ContextState>,
    pub preempt_enter: fn() -> usize,
    pub preempt_exit: unsafe fn(usize),
    pub preempt_exit_irq_return: unsafe fn(usize),
    pub irq_save_and_disable: fn() -> usize,
    pub irq_restore: unsafe fn(usize),
    pub hardirq_enter: fn(),
    pub hardirq_exit: fn(),
}

struct ExternalContext<'ops>(&'ops ContextOperations);

impl ContextBackend for ExternalContext<'_> {
    type PreemptState = usize;
    type IrqState = usize;

    fn preempt_enter(&self) -> Self::PreemptState {
        (self.0.preempt_enter)()
    }

    fn preempt_exit(&self, state: Self::PreemptState) {
        // SAFETY: every caller passes a token returned by this backend.
        unsafe { (self.0.preempt_exit)(state) };
    }

    fn preempt_exit_irq_return(&self, state: Self::PreemptState) {
        // SAFETY: every caller passes the paired token while IRQs remain disabled.
        unsafe { (self.0.preempt_exit_irq_return)(state) };
    }

    fn irq_save_and_disable(&self) -> Self::IrqState {
        (self.0.irq_save_and_disable)()
    }

    fn irq_restore(&self, state: Self::IrqState) {
        // SAFETY: every caller passes the state returned by this backend.
        unsafe { (self.0.irq_restore)(state) };
    }
}

/// Opaque execution-context state returned to an external wrapper.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct ContextState {
    preempt: usize,
    irq: usize,
}

impl ContextState {
    pub const fn new(preempt: usize, irq: usize) -> Self {
        Self { preempt, irq }
    }

    pub const fn preempt(self) -> usize {
        self.preempt
    }

    pub const fn irq(self) -> usize {
        self.irq
    }
}

#[inline(always)]
pub fn context_enter(context: u8, operations: &ContextOperations) -> ContextState {
    let backend = ExternalContext(operations);
    match context {
        CONTEXT_RAW => ContextState::new(0, 0),
        CONTEXT_PREEMPT => ContextState::new(backend.preempt_enter(), 0),
        CONTEXT_IRQSAVE => ContextState::new(0, backend.irq_save_and_disable()),
        CONTEXT_PREEMPT_IRQSAVE => {
            if let Some(enter) = operations.preempt_irqsave_enter {
                return enter();
            }
            let (preempt, irq) = enter_preempt_irqsave(&backend);
            ContextState::new(preempt, irq)
        }
        _ => panic!("unknown external lock context {context}"),
    }
}

#[inline(always)]
pub fn context_exit(context: u8, state: ContextState, operations: &ContextOperations) {
    let backend = ExternalContext(operations);
    match context {
        CONTEXT_RAW => {}
        CONTEXT_PREEMPT => backend.preempt_exit(state.preempt),
        CONTEXT_IRQSAVE => backend.irq_restore(state.irq),
        CONTEXT_PREEMPT_IRQSAVE => {
            exit_preempt_irqsave((state.preempt, state.irq), &backend);
        }
        _ => panic!("unknown external lock context {context}"),
    }
}

pub fn irq_return_preempt_enter(operations: &ContextOperations) -> usize {
    ExternalContext(operations).preempt_enter()
}

/// # Safety
///
/// `state` must come from [`irq_return_preempt_enter`] on the same execution
/// context and remain nested inside the active raw IRQ-save guard.
pub unsafe fn irq_return_preempt_exit(state: usize, operations: &ContextOperations) {
    ExternalContext(operations).preempt_exit_irq_return(state);
}

pub fn hardirq_enter(operations: &ContextOperations) {
    (operations.hardirq_enter)();
}

pub fn hardirq_exit(operations: &ContextOperations) {
    (operations.hardirq_exit)();
}
