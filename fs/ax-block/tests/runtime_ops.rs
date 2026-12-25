//! Exercise the library as built for consumers, in a separate test process.
#![cfg(not(target_os = "none"))]

extern crate ax_runtime;

use std::sync::Arc;

use ax_block::{
    BlockResult,
    os::{
        BlockNotification, BlockRuntimeOps, BlockThread, has_runtime_ops, runtime_ops,
        set_runtime_ops,
    },
};

struct Adapter(usize);

impl BlockRuntimeOps for Adapter {
    fn current_cpu(&self) -> usize {
        self.0
    }
    fn online_cpu_count(&self) -> usize {
        4
    }
    fn can_block(&self) -> bool {
        true
    }
    fn notification(&self) -> Arc<dyn BlockNotification> {
        unreachable!()
    }
    fn spawn_pinned(
        &self,
        _: String,
        _: usize,
        _: Box<dyn FnOnce() + Send + 'static>,
    ) -> BlockResult<Box<dyn BlockThread>> {
        unreachable!()
    }
}

#[test]
fn readers_observe_each_installation() {
    set_runtime_ops(&Adapter(1));
    assert!(has_runtime_ops());
    assert_eq!(runtime_ops().unwrap().current_cpu(), 1);
    set_runtime_ops(&Adapter(2));
    assert_eq!(runtime_ops().unwrap().current_cpu(), 2);
    set_runtime_ops(&Adapter(3));
    assert_eq!(runtime_ops().unwrap().current_cpu(), 3);
}
