#![cfg(feature = "host-test")]

use std::{sync::Mutex, vec::Vec};

// The linked host-test runtime supplies TaskRuntime; this test exercises
// opaque callback transactions, not hardware IRQ or scheduler behavior.
use ax_runtime as _;
use ax_sync::interface::{CONTEXT_PREEMPT_IRQSAVE, CONTEXT_RAW};
use ax_task::runtime::sync::{ContextOperations, ContextState, context_enter, context_exit};

const PREEMPT_TOKEN: usize = 0x1111;
const IRQ_TOKEN: usize = 0x2222;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Event {
    PreemptEnter,
    IrqDisable,
    IrqRestore(usize),
    PreemptExit(usize),
}

static TEST_LOCK: Mutex<()> = Mutex::new(());
static EVENTS: Mutex<Vec<Event>> = Mutex::new(Vec::new());

fn record(event: Event) {
    EVENTS.lock().unwrap().push(event);
}

fn preempt_enter() -> usize {
    record(Event::PreemptEnter);
    PREEMPT_TOKEN
}

unsafe fn preempt_exit(state: usize) {
    record(Event::PreemptExit(state));
}

unsafe fn preempt_exit_irq_return(_state: usize) {}

fn irq_save_and_disable() -> usize {
    record(Event::IrqDisable);
    IRQ_TOKEN
}

unsafe fn irq_restore(state: usize) {
    record(Event::IrqRestore(state));
}

fn no_op() {}

fn operations() -> ContextOperations {
    ContextOperations {
        preempt_irqsave_enter: None,
        preempt_enter,
        preempt_exit,
        preempt_exit_irq_return,
        irq_save_and_disable,
        irq_restore,
        hardirq_enter: no_op,
        hardirq_exit: no_op,
    }
}

fn take_events() -> Vec<Event> {
    core::mem::take(&mut *EVENTS.lock().unwrap())
}

#[test]
fn combined_bridge_preserves_tokens_and_restores_irq_before_preempt() {
    let _serial = TEST_LOCK.lock().unwrap();
    take_events();

    fn paired_enter() -> ContextState {
        let irq = irq_save_and_disable();
        ContextState::new(preempt_enter(), irq)
    }

    for paired in [false, true] {
        let mut provider = operations();
        if paired {
            provider.preempt_irqsave_enter = Some(paired_enter);
        }
        let state = context_enter(CONTEXT_PREEMPT_IRQSAVE, &provider);
        assert_eq!(state, ContextState::new(PREEMPT_TOKEN, IRQ_TOKEN));
        let expected = if paired {
            [Event::IrqDisable, Event::PreemptEnter]
        } else {
            [Event::PreemptEnter, Event::IrqDisable]
        };
        assert_eq!(take_events(), expected);

        context_exit(CONTEXT_PREEMPT_IRQSAVE, state, &provider);
        assert_eq!(
            take_events(),
            [
                Event::IrqRestore(IRQ_TOKEN),
                Event::PreemptExit(PREEMPT_TOKEN)
            ]
        );
    }
}

#[test]
fn raw_bridge_does_not_invoke_callbacks() {
    let _serial = TEST_LOCK.lock().unwrap();
    take_events();

    let state = context_enter(CONTEXT_RAW, &operations());
    assert_eq!(state, ContextState::new(0, 0));
    context_exit(CONTEXT_RAW, state, &operations());

    assert!(take_events().is_empty());
}
