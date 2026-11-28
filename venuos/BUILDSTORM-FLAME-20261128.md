# BuildStorm 双架构火焰图与调用统计

双架构的物理栈图、内联图与入口榜均已完成，四次完整 BuildStorm 全部成功。复制家族占内核叶子样本的 RV64 12.43%、LA64 12.48%；采样叶子中入口最多的分别为 RV64 `memcpy` 201,471,074 次和 LA64 `__SpinOps_acquire` 309,631,940 次。采样与入口计数来自独立运行，以下同时给出调用来源和口径边界。

## 1. 采集口径

两边均使用十二核、8 GiB、官方工作负载和相同物理核布局，不修改生产内核或构建配置。RV64 沿用已经验证的 Sstc 候选，LA64 沿用当前生产冻结版本；两边的内存预填页策略差异保持现状。

RV64 配置另外指定 `codegen-units=1`、`inline-threshold=1000` 和 `inlinehint-threshold=2000`，LA64 配置未指定这些额外 Rust 参数。因此独立机器函数数量、入口调用次数和内联形态也受编译策略影响；本实验描述当前选定配置，不把所有差异归因于 ISA。

### 1.1 自耗时采样

[`buildstorm-flame.py`](scripts/buildstorm-flame.py) 的 `run()` 复用冻结产物，独立复制官方根盘，启动前连续两次检查宿主缓存驻留为零，再通过 QMP 绑定十二个 vCPU。qperf 绑定 Plugin API v7，故采样使用 QEMU 11.1.1，配置为 99 Hz、FP 深度上限 256、回调门限 1024 和队列 4096。该诊断运行与官方 QEMU 10.0.2 的性能计时分离。

qperf 在内核执行点争用全局宿主时钟采样预算，并非按每个 vCPU 的 CPU 时钟采样。因此叶子样本占比表示这一方案下的内核自耗时热点；`samples / 99` 只作为采样时间当量，不是累计 CPU 秒数，也不是逐次调用的起止计时。图不包含 Rust 编译器的用户态热点，不能把全部运行耗时分摊到这些内核叶子上。

采样区间通过插件安装消息与编译开始、结束的串口接收时间对齐，保留在 `window.json`；这包含边界误差和少量脚本包装处理。区间内外使用互补选择校验，不把启动、工具链检查和小构建直接混入主图。

### 1.2 入口调用计数

[`function-entries/plugin.c`](probes/function-entries/plugin.c) 使用官方 QEMU 10.0.2 的 API v4，对冻结 ELF 中有大小的 `STT_FUNC` 入口逐次计数。每个 vCPU 独占自己的计数数组和调用边表，入口处读取 `ra`，以返回地址减一所在的机器函数作为调用来源；不在同一次运行中加载采样器。开始、结束标记包围官方 T0/T1，停止后排空在途回调再生成快照。

这份计数表示插桩运行中的真实入口命中，插桩本身仍可能改变调度和中断时序。内联调用没有独立入口，不能恢复其源语言调用次数；尾调用可能保留祖先返回地址，异常入口等不遵循普通调用约定的符号也不能仅凭 RA 确定调用者。未知来源会明确保留，函数内部跳回首指令的情况另加标志。不得把另一次采样运行的时间当量除以这里的次数，推导“单次调用延迟”。

### 1.3 叶子定义

[`analyze-buildstorm-flame.py`](scripts/analyze-buildstorm-flame.py) 的 `sampled()` 把原始 PC 映射到有界 ELF 函数区间，主图保留物理函数帧。每条栈最上层正在执行的函数形成自耗时叶子，即使该函数在其他时刻调用过子函数，也可以成为采样叶子。调用榜同时保留全部入口和曾出现在采样叶子中的入口。

另一个机器叶子榜使用 `static_calls()` 解码反汇编，只选没有链接调用指令的函数；这允许尾跳，不代表没有下游逻辑函数，与采样树上的叶子也不同。内联展开图则使用 DWARF 展示源函数的嵌套关系，供分析 guard、原子操作和体系结构寄存器路径，不为内联节点捏造独立入口计数。

## 2. 工具验证

验证覆盖计数准确性、采样解码、符号归属和输入一致性。工具输出只在完整官方编译成功、计数窗口闭合且校验通过后纳入统计。

### 2.1 计数与解码

[`calibration.S`](probes/function-entries/calibration.S) 在真实官方 QEMU 中固定调用外层函数 10,000 次、嵌套函数 10,000 次、叶子 30,000 次。`buildstorm-entry-profile.py::calibrate()` 检查全部次数，以及叶子分别来自外层 20,000 次、嵌套层 10,000 次；最终探针通过。`aggregate()` 还要求每个 vCPU 的函数入口次数逐项等于对应入边次数之和。

独立 v3 解码器依据 qperf 的 `SampleRecord` 布局和本地 bincode 2.0.1 实现读取原始记录，使用已有不可变采样文件验证：总数 35,673、编译区间 33,331，与严格 Rust 解码器一致，截断记录被拒绝。正式分析再次要求两架构的总记录数、区间记录数、folded 权重和叶子总数一致。

### 2.2 符号与来源

原分析器可能把 RV64 的 `$xrv64…` 汇编映射符号当成函数名。主图直接使用 `STT_FUNC` 地址区间；内联图另建分析 ELF 副本，仅移除汇编映射符号，并逐段核对 `.text`、`.head.text` 和全部 `.debug_*` 的地址、大小及 SHA256 不变。原冻结 ELF 和实际启动镜像保持不变。

标准 SVG 使用 [FlameGraph](https://github.com/brendangregg/FlameGraph) 渲染，固定提交为 `41fee1f99f9276008b7cd112fca19dc3ea84ac32`；工具副本、来源 URL 和哈希保存在实验日志中。SVG 可在浏览器中缩放和搜索。完整原始记录位于 `venuos/logs/flame-20261128/`，不把含探针的诊断耗时用于性能收益判断。

## 3. 火焰图产物

主图按物理函数归属生成，内联图展开源函数。完整排名保留全限定函数名、地址和所有调用边；正文对常用类型缩短了命名空间。

### 3.1 图与榜单

两架构均有可缩放、可搜索的 SVG，以及可直接处理的 JSON 和 TSV。主图的矩形宽度是采样权重，父节点包含后代，叶子自耗时榜只统计每条栈正在执行的最后一个物理函数。

| 架构 | 物理栈图 | 内联展开图 | 自耗时榜 | 入口榜 | 调用来源 |
| --- | --- | --- | --- | --- | --- |
| RV64 | [SVG](results/flame-20261128/rv64/flamegraph.svg) | [SVG](results/flame-20261128/rv64/inline-flamegraph.svg) | [TSV](results/flame-20261128/rv64/leaf-time-ranking.tsv) | [TSV](results/flame-20261128/rv64/entry-ranking.tsv) | [TSV](results/flame-20261128/rv64/entry-callers.tsv) |
| LA64 | [SVG](results/flame-20261128/la64/flamegraph.svg) | [SVG](results/flame-20261128/la64/inline-flamegraph.svg) | [TSV](results/flame-20261128/la64/leaf-time-ranking.tsv) | [TSV](results/flame-20261128/la64/entry-ranking.tsv) | [TSV](results/flame-20261128/la64/entry-callers.tsv) |

逐函数完整信息另见各架构的 `leaf-time-ranking.json`、`entry-ranking.json`、`inline-leaf-time-ranking.json`，两架构总览为 [summary.json](results/flame-20261128/summary.json)，来源与校验为 [evidence.json](results/flame-20261128/evidence.json)。归档时仅把 TSV 中未统计的入口次数空字段规范为 `NA`，原始 JSON 数值与采集、分析时的工具哈希均保留不变；后续导出工具也使用这一显式缺失值。

### 3.2 采样质量

两轮采样均成功完成官方编译，丢样和采样失败为零，未达到 256 帧深度上限。下表中的未知叶子指不能归属到有界 `STT_FUNC` 的 PC；图中保留原地址，不把它们伪装成函数。

| 架构 | 全程样本 | 编译区间样本 | 最深栈 | 未归属叶子 | 计数区间入口总数 | 未知 RA 来源占比 |
| --- | --- | --- | --- | --- | --- | --- |
| RV64 | 105,395 | 97,216 | 34 | 705 / 0.725% | 1,229,462,253 | 0.098% |
| LA64 | 119,254 | 112,501 | 38 | 190 / 0.169% | 3,857,515,171 | 0.093% |

全部四次诊断均使用十二核和 8 GiB；诊断耗时不参与性能加速或双架构速度比较。入口统计逐核校验入边之和，机器入口回跳风险另有标志。

## 4. 叶子自耗时热点

本节按每个物理函数聚合全部调用栈上的叶子样本。时间当量等于样本数除以 99，仅描述这次采样的权重；不同采集方法的数值不组成单次调用延迟。

### 4.1 RV64 自耗时

物理函数的前八项如下，内联展开图可继续追到复制循环、锁等待与寄存器访问。入口次数来自另一轮官方 QEMU 诊断。

| 函数 | 叶子样本 | 占内核样本 | 采样时间当量/s | 入口次数 |
| --- | --- | --- | --- | --- |
| `memcpy` | 12,084 | 12.43% | 122.06 | 201,471,074 |
| `<TaskSystem>::activate_waking_thread_locked` | 3,993 | 4.11% | 40.33 | 395,551 |
| `<GlobalAllocator>::dealloc` | 3,914 | 4.03% | 39.54 | 50,790,753 |
| `park::on_clock_event` | 3,429 | 3.53% | 34.64 | 354,148 |
| `<GlobalAllocator>::alloc::{closure#0}` | 3,139 | 3.23% | 31.71 | 50,945,918 |
| `<PercpuSlab as buddy_slab_allocator::slab::SlabTrait>::alloc` | 2,778 | 2.86% | 28.06 | 49,681,502 |
| `clock_event::timer_irq_handler` | 2,692 | 2.77% | 27.19 | 370,864 |
| `memset` | 2,229 | 2.29% | 22.52 | 2,964,042 |

内联叶子的前三项为：`compiler_builtins::mem::impls::copy_forward::copy_forward_aligned_words` 6.57%；`core::sync::atomic::atomic_load::<usize, false>` 3.37%；`<alloc::collections::btree::node::NodeRef<alloc::collections::btree::node::marker::Immut, mm_objects::MappingSlotKey, alloc::sync::Arc<mm_objects::MappingSlot>, alloc::collections::btree::node::marker::LeafOrInternal>>::find_key_index::<mm_objects::MappingSlotKey>` 2.94%。这些内联节点没有独立入口调用次数。

### 4.2 LA64 自耗时

物理函数的前八项如下，内联展开图可继续追到复制循环、锁等待与寄存器访问。入口次数来自另一轮官方 QEMU 诊断。

| 函数 | 叶子样本 | 占内核样本 | 采样时间当量/s | 入口次数 |
| --- | --- | --- | --- | --- |
| `compiler_builtins::mem::memcpy` | 13,520 | 12.02% | 136.57 | 272,238,623 |
| `__SpinOps_acquire` | 12,859 | 11.43% | 129.89 | 309,631,940 |
| `memset` | 3,344 | 2.97% | 33.78 | 5,130,127 |
| `ax_runtime::sync_provider::context_preempt_enter` | 3,030 | 2.69% | 30.61 | 225,603,849 |
| `<TaskSystem>::activate_waking_thread_locked` | 2,966 | 2.64% | 29.96 | 1,092,695 |
| `<alloc::collections::btree::map::IntoIter<mm_objects::MappingSlotKey, alloc::sync::Arc<mm_objects::MappingSlot>> as core::ops::drop::Drop>::drop` | 2,930 | 2.60% | 29.60 | 3,871 |
| `<mm_objects::RmapSet>::replace_reserved` | 2,715 | 2.41% | 27.42 | 18,041,392 |
| `TaskRuntime::preempt_guard_enter` | 2,156 | 1.92% | 21.78 | 249,351,236 |

内联叶子的前三项为：`compiler_builtins::mem::impls::copy_forward::copy_forward_aligned_words` 7.90%；`core::sync::atomic::atomic_load::<u8, false>` 5.87%；`core::core_arch::loongarch_shared::ibar::<0>` 5.26%。这些内联节点没有独立入口调用次数。

## 5. 入口调用频率

主榜在实际采样叶子中按独立入口命中排序，并给出返回地址归属的最大调用来源。完整入口榜还包含没有被采到叶子的函数；所有前列项目均核对内部直接回跳标志，避免把已识别的入口循环误称作普通函数调用。

### 5.1 RV64 入口次数

下表保留调用次数最高的八个采样叶子，调用者表示 RA 减一所归属的机器函数，尾调用和异常入口的边界遵循第 1 节。

| 函数 | 入口次数 | 入口/秒 | 最大调用来源 | 来源次数 |
| --- | --- | --- | --- | --- |
| `memcpy` | 201,471,074 | 264,351 | `<MmPin>::resolve_read_batch` | 69,624,577 |
| `cow_index::insert_node` | 74,213,601 | 97,376 | `cow_index::insert_node` | 68,505,313 |
| `cow_index::rebalance` | 68,680,405 | 90,116 | `cow_index::insert_node` | 62,813,336 |
| `__MemIf_phys_to_virt` | 66,401,549 | 87,126 | `<MmPin>::handle_page_fault_result` | 20,710,060 |
| `<GlobalAllocator>::alloc` | 50,945,918 | 66,846 | `alloc::boxed::box_new_uninit (.3085)` | 9,274,732 |
| `<GlobalAllocator>::alloc::{closure#0}` | 50,945,918 | 66,846 | `<GlobalAllocator>::alloc` | 50,945,918 |
| `<GlobalAllocator>::dealloc` | 50,790,753 | 66,643 | `<alloc::sync::Arc<mm_objects::MappingSlot>>::drop_slow` | 9,385,462 |
| `<PercpuSlab as buddy_slab_allocator::slab::SlabTrait>::alloc` | 49,681,502 | 65,187 | `<GlobalAllocator>::alloc::{closure#0}` | 49,681,502 |

若严格限定为没有链接调用指令的机器叶子，第一名是 `<starry_kernel::mm::aspace::backend::file::CachedFilePage as core::any::Any>::type_id`，入口 7,829,796 次，叶子样本 8 个。完整结果见 `machine-leaf-entry-ranking.json`；它与采样树叶子的定义不同。

### 5.2 LA64 入口次数

下表保留调用次数最高的八个采样叶子，调用者表示 RA 减一所归属的机器函数，尾调用和异常入口的边界遵循第 1 节。

| 函数 | 入口次数 | 入口/秒 | 最大调用来源 | 来源次数 |
| --- | --- | --- | --- | --- |
| `__SpinOps_acquire` | 309,631,940 | 488,828 | `<GlobalAllocator>::alloc` | 113,683,532 |
| `compiler_builtins::mem::memcpy` | 272,238,623 | 429,794 | `<MmPin>::handle_page_fault_result` | 84,288,105 |
| `memcpy` | 272,238,623 | 429,794 | `<MmPin>::handle_page_fault_result` | 84,288,105 |
| `TaskRuntime::preempt_guard_enter` | 249,351,236 | 393,660 | `<ax_task::sync::mutex::PiMutexAlgorithm>::spin_on_owner` | 102,000,389 |
| `ax_runtime::sync_provider::context_preempt_enter` | 225,603,849 | 356,169 | `__SpinOps_acquire` | 200,609,911 |
| `<ax_task::runtime::lock::preempt::PreemptScope as core::ops::drop::Drop>::drop` | 118,618,047 | 187,267 | `<ax_task::sync::mutex::PiMutexAlgorithm>::spin_on_owner` | 102,000,389 |
| `TaskRuntime::current_cpu_remote_handle` | 116,837,004 | 184,455 | `<ax_task::sync::mutex::PiMutexAlgorithm>::spin_on_owner` | 102,000,389 |
| `TaskRuntime::preempt_guard_exit` | 115,585,073 | 182,479 | `<mm_objects::MappingSlot>::detach` | 19,518,773 |

若严格限定为没有链接调用指令的机器叶子，第一名是 `memcpy`，入口 272,238,623 次，叶子样本 515 个。完整结果见 `machine-leaf-entry-ranking.json`；它与采样树叶子的定义不同。

## 6. 调用来源与后续归因

两种统计展示不同维度：采样父帧描述热点出现的栈环境，入口入边描述该函数被进入时返回地址的来源。FP 展开可能跳过无帧汇编或序言，两者不要求逐项同名。

### 6.1 内存复制来源

内存复制是两边共同的最大物理叶子热点，当前次数和主要调用来源如下。这里的比例是占该复制函数入口次数的比例，不代表复制字节数或对应自耗时比例。

LA64 的 `memcpy` 包装层尾跳到 `compiler_builtins::mem::memcpy`，两者各命中 272,238,623 次；这不代表复制了两遍数据。RV64 的 Rust 复制实现已并入 `memcpy`，没有独立实体入口。只合并互斥的叶子样本，复制家族占比分别为 RV64 12.43%、LA64 12.48%，两边接近；不能将两层入口简单相加作为复制次数。

| 架构 | 复制函数 | 调用来源 | 来源次数 | 占该函数入口 |
| --- | --- | --- | --- | --- |
| RV64 | `memcpy` | `<MmPin>::resolve_read_batch` | 69,624,577 | 34.56% |
| RV64 | `memcpy` | `starry_kernel::file::release_locks_on_close` | 28,872,884 | 14.33% |
| RV64 | `memcpy` | `<starry_kernel::mm::aspace::AddrSpace>::publish_prepared_pte_owners` | 9,993,156 | 4.96% |
| RV64 | `memcpy` | `<mm_objects::PageObject>::publish_slot_graph` | 9,725,530 | 4.83% |
| LA64 | `compiler_builtins::mem::memcpy` | `<MmPin>::handle_page_fault_result` | 84,288,105 | 30.96% |
| LA64 | `compiler_builtins::mem::memcpy` | `starry_kernel::file::release_locks_on_close` | 27,092,473 | 9.95% |
| LA64 | `compiler_builtins::mem::memcpy` | `<starry_kernel::mm::aspace::AddrSpace>::publish_mutation_classified` | 14,288,795 | 5.25% |
| LA64 | `compiler_builtins::mem::memcpy` | `<starry_kernel::mm::aspace::AddrSpace>::capture_mapping_preimage_ranges` | 12,505,948 | 4.59% |

RV64 的复制热点中，最近恢复的采样父帧主要为 `<MmPin>::resolve_read_batch` 2,726 个样本；`park::on_clock_event` 1,924 个样本；`<ax_task::sched::system::cpu::remote::run_queue::CpuRunQueueState>::enqueue_task` 1,242 个样本。

LA64 的复制热点中，最近恢复的采样父帧主要为 `<MmPin>::handle_page_fault_result` 3,926 个样本；`<TaskSystem>::activate_waking_thread_locked` 1,355 个样本；`<starry_kernel::mm::aspace::AddrSpace>::publish_mutation_classified` 669 个样本。

`MmPin::resolve_read_batch()` 位于 [fault-around 批处理](../os/StarryOS/kernel/src/mm/aspace/lifecycle/fault_around/batch.rs)，一次缺页可在内部处理多个页面、更新索引和发布归属，因此较低缺页总数仍可伴随大量复制与元数据操作。`memcpy` 的次数不能代替字节量，当前也没有测量按调用来源区分的复制大小。

### 6.2 分配器与调度路径

RV64 的唤醒、内存分配/释放和索引操作，以及 LA64 的分配器自旋路径，是本次图中可继续量化的对象。`TaskSystem::activate_waking_thread_locked()` 在[唤醒激活](../components/ax-task/src/sched/system/task_system/dispatch/wake/activation.rs)，`park::on_clock_event()` 在[时钟事件处理](../components/ax-task/src/thread/current/park.rs)。这些路径包括调度记账和对象移动，不能等同于设置定时比较器的成本。

LA64 的 `__SpinOps_acquire` 主要位于全局分配器 `alloc/dealloc` 栈中，经 [RuntimeSpinOps::acquire](../os/arceos/modules/axruntime/src/sync_provider.rs) 进入共享锁路径。内联图中的 `ibar::<0>` 主要由 `core::hint::spin_loop()` 产生；仓库固定工具链 `nightly-2026-09-04` 的 `library/core/src/hint.rs` 确认 LoongArch 使用这一实现。该观察不能单独量化一条指令的代价。

本轮提供热点和频率证据，没有修改这些生产路径，也没有测量单次陷阱、锁等待、TLB 同步或内存复制的净成本。两边现有内存策略与内联参数有差异，采样和计数又各只有一次完整诊断，不把这些占比直接换算成相对 Linux 的剩余秒数。
