# StarryOS qperf Performance Report

- arch: `loongarch64`
- result: `ok`
- samples: `3`
- artifacts: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest`
- host elapsed seconds: `26.01435`
- host user seconds: `23.138589`
- host system seconds: `0.348973`
- workload window: `25.860591714999998` -> `25.963557603`
- host perf scope: `host_qemu_process`
- host perf note: `host perf stat measures the host QEMU process, not guest PMU counters`
- workload elapsed seconds: `0.1029658880000035`
- callchain mode: `fp`
- callchain avg depth: `15.333333333`
- callchain max depth: `12`
- callchain unwind success: `3`

## Artifacts

- markdown: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest/report.md`
- report: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest/report.json`
- flamegraph: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest/qperf/flamegraph.svg`
- flamegraph_workload: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest/qperf/flamegraph.workload.svg`
- flamegraph_boot: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest/qperf/flamegraph.boot.svg`
- flamegraph_post: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest/qperf/flamegraph.post.svg`
- flamegraph_focus: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest/qperf/flamegraph.focus.svg`
- flamegraph_html: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest/qperf/flamegraph.html`
- folded: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest/qperf/stack.folded`
- hotspots_csv: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest/hotspots.csv`
- hotspot_categories_csv: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest/hotspot_categories.csv`
- summary_txt: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest/qperf/summary.txt`
- stack_depth_summary: `/home/wzy/Venuos/venuos/logs/qperf-smoke/perf/loongarch64/latest/qperf/stack-depth-summary.csv`

## Workload Metrics

No workload stdout metrics were parsed.

## Hotspot Categories

| Category | Axis | Samples | Percent |
|---|---|---:|---:|
| `scheduler_wait_preempt` | `bottleneck` | 3 | 100.00% |
| `allocator` | `bottleneck` | 1 | 33.33% |
| `memcpy` | `bottleneck` | 1 | 33.33% |
| `block_io_path` | `subsystem` | 0 | 0.00% |
| `lock_mutex_wait` | `bottleneck` | 0 | 0.00% |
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
| `<alloc::boxed::Box<dyn core::ops::function::FnOnce<(), Output = ()> + core::marker::Send> as core::ops::function::FnOnce<()>>::call_once` | 3 | 6.52% |
| `<starry_kernel::task::user::new_user_task::{closure#0} as core::ops::function::FnOnce<()>>::call_once::{shim:vtable#0}` | 3 | 6.52% |
| `ax_task::thread::execution::thread_entry` | 3 | 6.52% |
| `core[33446163e2ad31e5]::ptr::drop_glue::<alloc[4258a27fccdd77e0]::sync::Arc<ax_task[ddd76d3951842594]::thread::handle::ThreadCore>>+0x5f` | 3 | 6.52% |
| `starry_kernel::task::user::new_user_task::{closure#0}` | 3 | 6.52% |
| `<starry_kernel::mm::aspace::lifecycle::MmPin>::handle_page_fault_result` | 2 | 4.35% |
| `<starry_kernel::mm::aspace::lifecycle::MmPin>::handle_page_fault_with_available_memory` | 2 | 4.35% |
| `starry_kernel::task::user::handle_user_page_fault` | 2 | 4.35% |
| `<alloc::raw_vec::RawVecInner>::try_reserve` | 1 | 2.17% |
| `<core::result::Result<(), starry_kernel::error::StarryError>>::and_then::<(ax_memory_addr::addr::VirtAddr, ax_memory_addr::addr::VirtAddr, alloc::vec::Vec<kernel_elf_parser::auxv::AuxEntry>), starry_kernel::mm::loader::load_user_app::{closure#0}>` | 1 | 2.17% |
| `<starry_kernel::mm::aspace::AddrSpace>::map` | 1 | 2.17% |
| `<starry_kernel::mm::aspace::AddrSpace>::map_with_permissions` | 1 | 2.17% |
| `<starry_kernel::mm::aspace::AddrSpace>::map_with_permissions_mode` | 1 | 2.17% |
| `<starry_kernel::mm::aspace::AddrSpace>::map_with_permissions_mode_classified` | 1 | 2.17% |
| `<starry_kernel::mm::aspace::AddrSpace>::map_with_reported_flags` | 1 | 2.17% |
| `<starry_kernel::mm::aspace::AddrSpace>::prepare_fault_materialization` | 1 | 2.17% |
| `<starry_kernel::mm::aspace::AddrSpace>::prepare_page_fault` | 1 | 2.17% |
| `<starry_kernel::mm::aspace::AddrSpace>::set_mapping_graph_receipt_delta` | 1 | 2.17% |
| `<starry_kernel::mm::aspace::MappingGraphSnapshot>::delta_to` | 1 | 2.17% |
| `<starry_kernel::mm::aspace::ResidentPageCounts>::checked_delta_to` | 1 | 2.17% |

## Fix Candidates

### copy_overhead

- trigger: `compiler_builtins::mem::memcpy`
- percent: `2.17%`
- files: `drivers`, `platform`, `os/StarryOS/kernel/src/syscall`
- strategy: Inspect repeated buffer copies in the hot path; prefer scatter-gather buffers or one-copy handoff where the driver API allows it.

