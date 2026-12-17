//! Runtime observations for scheduler and execution-context diagnostics.

#[cfg(feature = "qperf-metrics")]
pub use crate::thread::scheduler_events::{
    QperfRuntimeSchedulerMetricsSnapshot, qperf_runtime_scheduler_metrics_snapshot,
};
pub use crate::thread::{
    context::diagnose_current_stack_guard_page_fault,
    runtime_impl::{
        CpuSampleHook, SchedSwitchTraceHook, SchedWakeTraceHook, install_cpu_sample_hook,
        install_sched_switch_trace_hook, install_sched_wake_trace_hook, publish_cpu_sample_gate,
        publish_diagnostic_capture_gate, publish_sched_switch_trace_gate,
        publish_sched_wake_trace_gate,
    },
    scheduler_events::timer_irq_count,
};
