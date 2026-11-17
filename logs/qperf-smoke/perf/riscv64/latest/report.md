# StarryOS qperf Performance Report

- arch: `riscv64`
- result: `ok`
- samples: `15`
- artifacts: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest`
- host elapsed seconds: `45.688238`
- host user seconds: `45.918635`
- host system seconds: `0.399977`
- workload window: `45.286533483` -> `45.637361052`
- host perf scope: `host_qemu_process`
- host perf note: `host perf stat measures the host QEMU process, not guest PMU counters`
- workload elapsed seconds: `0.35082756900000334`
- callchain mode: `fp`
- callchain avg depth: `30.533333333`
- callchain max depth: `21`
- callchain unwind success: `14`

## Artifacts

- markdown: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest/report.md`
- report: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest/report.json`
- flamegraph: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest/qperf/flamegraph.svg`
- flamegraph_workload: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest/qperf/flamegraph.workload.svg`
- flamegraph_boot: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest/qperf/flamegraph.boot.svg`
- flamegraph_post: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest/qperf/flamegraph.post.svg`
- flamegraph_focus: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest/qperf/flamegraph.focus.svg`
- flamegraph_html: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest/qperf/flamegraph.html`
- folded: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest/qperf/stack.folded`
- hotspots_csv: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest/hotspots.csv`
- hotspot_categories_csv: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest/hotspot_categories.csv`
- summary_txt: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest/qperf/summary.txt`
- stack_depth_summary: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/riscv64/latest/qperf/stack-depth-summary.csv`

## Workload Metrics

No workload stdout metrics were parsed.

## Hotspot Categories

| Category | Axis | Samples | Percent |
|---|---|---:|---:|
| `scheduler_wait_preempt` | `bottleneck` | 14 | 93.33% |
| `allocator` | `bottleneck` | 5 | 33.33% |
| `lock_mutex_wait` | `bottleneck` | 5 | 33.33% |
| `memcpy` | `bottleneck` | 1 | 6.67% |
| `block_io_path` | `subsystem` | 0 | 0.00% |
| `memmove` | `bottleneck` | 0 | 0.00% |
| `net_inflight_btree` | `subsystem` | 0 | 0.00% |
| `net_rx_tx_path` | `subsystem` | 0 | 0.00% |
| `pci_probe_transport` | `subsystem` | 0 | 0.00% |
| `virtio_notify_kick` | `bottleneck` | 0 | 0.00% |
| `virtqueue_add` | `bottleneck` | 0 | 0.00% |
| `virtqueue_add_notify_wait_pop` | `bottleneck` | 0 | 0.00% |
| `virtqueue_pop_complete` | `bottleneck` | 0 | 0.00% |
| `vsock_tx_rx_path` | `subsystem` | 0 | 0.00% |

## Top Functions

| Function | Samples | Percent |
|---|---:|---:|
| `<alloc::boxed::Box<dyn core::ops::function::FnOnce<(), Output = ()> + core::marker::Send> as core::ops::function::FnOnce<()>>::call_once` | 14 | 3.06% |
| `ax_task::thread::execution::thread_entry` | 14 | 3.06% |
| `core::ptr::drop_glue::<alloc::sync::Arc<ax_task::thread::handle::ThreadCore>>` | 14 | 3.06% |
| `<starry_kernel::task::user::new_user_task::{closure#0} as core::ops::function::FnOnce<()>>::call_once::{shim:vtable#0}` | 13 | 2.84% |
| `starry_kernel::syscall::handle_syscall` | 13 | 2.84% |
| `starry_kernel::task::user::new_user_task::{closure#0}` | 13 | 2.84% |
| `starry_kernel::syscall::task::execve::do_execve` | 9 | 1.97% |
| `starry_kernel::syscall::task::execve::sys_execve` | 9 | 1.97% |
| `<core::result::Result<(), starry_kernel::error::StarryError>>::and_then::<(ax_memory_addr::addr::VirtAddr, ax_memory_addr::addr::VirtAddr, alloc::vec::Vec<kernel_elf_parser::auxv::AuxEntry>), starry_kernel::mm::loader::load_user_app::{closure#0}>` | 8 | 1.75% |
| `<starry_kernel::mm::aspace::AddrSpace>::apply_populate_area` | 8 | 1.75% |
| `<starry_kernel::mm::aspace::AddrSpace>::populate_area` | 8 | 1.75% |
| `<starry_kernel::mm::aspace::AddrSpace>::populate_area_for_access` | 8 | 1.75% |
| `<starry_kernel::mm::loader::ElfLoader>::load` | 8 | 1.75% |
| `starry_kernel::mm::loader::load_user_app` | 8 | 1.75% |
| `starry_kernel::mm::loader::load_user_app::{closure#0}` | 8 | 1.75% |
| `starry_kernel::mm::loader::load_user_app_with_depth` | 8 | 1.75% |
| `starry_kernel::mm::loader::map_elf` | 8 | 1.75% |
| `<starry_kernel::mm::aspace::backend::MappingOperation as starry_kernel::mm::aspace::backend::MappingExecution>::populate` | 6 | 1.31% |
| `<starry_kernel::mm::aspace::backend::MappingOperation>::populate` | 6 | 1.31% |
| `<starry_kernel::mm::aspace::backend::cow::CowBackend as starry_kernel::mm::aspace::backend::MappingExecution>::populate` | 6 | 1.31% |

## Fix Candidates

### lock_contention

- trigger: `ax_sync::interface::spin_release`
- percent: `0.66%`
- files: `components`, `os/StarryOS`, `os/arceos/modules`
- strategy: Measure lock ownership scope around the hot function; move allocation/copy/syscall work outside the critical section.

