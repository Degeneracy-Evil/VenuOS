# BuildStorm 定时器调用链配对计时

本轮两架构各完成一次官方 BuildStorm，采用相同探针对定时器函数及选中子调用配对计时。RV64 / LA64 的 `on_clock_event` 平均 CPU 时间为 32.49 / 32.42 μs，几乎相同；整个定时器函数平均为 43.05 / 38.95 μs，RV64 高约 10.5%，累计仅多 3.38 个宿主 CPU 秒。当前证据不足以把此前约 27% 的 Linux 差距归为 IRQ 主导，根因尚未定位。

后续 [trap 与 IRQ 出入口测量](TRAP-BOUNDARY-20261129.md)已覆盖普通向量、恢复现场、返回转换和 IRQ 返回调度。部分 RV64 出入口单次更慢，但本轮全部 HAL IRQ 累计 CPU 少于 LA64，仍未找到这些直接路径能解释整体差距的证据。

## 1. 测量边界

本轮将此前火焰图里的定时器路径改为真实入口与返回配对，直接观察同一次调用的耗时。生产 Rust 代码、内核 ELF 与镜像保持冻结，不修改 memcpy，也没有执行性能优化。

### 1.1 冻结输入

[`profile-irq-duration.py`](scripts/profile-irq-duration.py) 的 `run()` 复用此前 RV64 Sstc 候选和 LA64 选定版本；两边串行运行，各完成一次完整官方 BuildStorm。统一为 12 vCPU、8 GiB、官方 QEMU 10.0.2、NUMA 节点 1，vCPU 绑定宿主 90、92 至 112，模拟器线程使用 114、116。私有磁盘副本启动前连续两次 mincore 检查为零，并在运行后重新核对冻结内核、QEMU 和原始磁盘内容哈希。

RV64 ELF SHA256 为 `ffd1120e172b9f8d63ecaea80556b89c6423adccc5c9402c941504f3e02ea749`，LA64 为 `9e05017ca2377cccf7b93901052e799ab226bf58cb1ce3e5b299d1960b32928c`。冻结版本间的中间 Rust 差异仅是回归测试断言，RV64 另带此前已验证的 Sstc 改动；两架构的内联参数和预填页 feature 差异仍保留。因此本轮比较当前配置，不能将结果完全归因为 ISA。

### 1.2 配对计时

[`irq-duration/plugin.c`](probes/irq-duration/plugin.c) 的 `execute()` 按 vCPU 保存 `Frame`，检查函数身份、入口/返回 SP 和 RA；`Path` 按选中祖先链聚合次数、累计时间和直方图。只允许 guest begin/end 标记之间开始的新定时器调用，结束后允许已进入的调用正常返回，退出时必须不存在未闭合帧。

`CLOCK_THREAD_CPUTIME_ID` 统计宿主 vCPU 线程实际占用 CPU 的时间，包括 QEMU 模拟工作；`CLOCK_MONOTONIC` 另记墙钟时间。CPU 时间扣除可测的 C 回调体开销，同时保留未扣除的原始值。TCG 插桩、寄存器同步及由探针引起的事件与调度变化仍然存在；这些数字不是 guest 周期，也不是实体硬件的 trap 延迟。

对应内核源码为 [`timer_irq_handler`](../os/arceos/modules/axruntime/src/clock_event_runtime.rs)、[`on_clock_event`](../components/ax-task/src/thread/current/park.rs) 和 [`activate_waking_thread_locked`](../components/ax-task/src/sched/system/task_system/dispatch/wake/activation.rs)。本轮只有三个选中边界。`timer_irq_handler` 从函数入口到 RET；`on_clock_event` 从入口到调用者继续执行的位置，包含 RV64 尾调用 `irq_guard_exit` 的清理；`activate_waking_thread_locked` 从入口到 RET。后两者仅在定时器祖先调用内计数。分层剩余时间只扣除选中子节点，仍含未布探针的下级函数和内联函数，不能当作纯叶子自耗时。

## 2. 调用链观测

旧栈用于选择路径，本轮配对时间用于判断这些路径实际消耗了多少 CPU。两类数据的采集版本、运行轮次和分母不同，不能直接相除得到单次延迟。

### 2.1 旧栈路径

[`analyze-irq-chains.py`](scripts/analyze-irq-chains.py) 的 `summarize()` 重新解码旧原始栈：RV64 计时区间内核样本 97,216 个，其中定时器祖先 31,005 个，占 31.89%；LA64 为 112,501 个中的 20,539 个，占 18.26%。两边定时器祖先样本约 90% 都进入 `on_clock_event`，主要后续路径均为到期处理、`IrqWaitCell` 通知、`wake_thread_source` 和 `activate_waking_thread_locked`。

qperf 的 [`on_translate()`](../tools/qperf/src/qemu.rs) 只为筛选后的内核地址安装执行门限；[`Profiler::sample()`](../tools/qperf/src/profiler.rs) 在门限触发时竞争全局宿主墙钟预算。预算到期而 guest 正在用户态时，只能等后续内核执行点获得样本。因此它适合寻找调用路径，样本比例不能视为累计 CPU 比例，更不能用另一轮入口次数换算逐次延迟。

### 2.2 同轮配对结果

各行只统计定时器祖先内的调用；累计列包含该行的子调用，因此不能把三行直接相加。

| 选中边界 | RV64 次数 | LA64 次数 | RV64 平均 CPU/μs | LA64 平均 CPU/μs | RV/LA | RV64 累计 CPU/s | LA64 累计 CPU/s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 定时器函数整体 | 357,169 | 307,863 | 43.05 | 38.95 | 1.105 | 15.375 | 11.990 |
| on_clock_event | 340,666 | 294,160 | 32.49 | 32.42 | 1.002 | 11.069 | 9.535 |
| 唤醒激活函数 | 70,056 | 56,578 | 12.32 | 14.15 | 0.871 | 0.863 | 0.800 |

将父层扣除选中子层后，三个剩余部分构成定时器总累计 CPU 时间。这里的剩余部分仍包含其他下级调用。

| 分段剩余部分 | RV64 CPU/s | LA64 CPU/s | RV64−LA64 CPU/s |
| --- | ---: | ---: | ---: |
| 定时器扣除 on_clock_event | 4.305 | 2.454 | +1.851 |
| on_clock_event 扣除选中唤醒激活 | 10.206 | 8.735 | +1.471 |
| 唤醒激活及其全部子调用 | 0.863 | 0.800 | +0.063 |

不扣 C 回调体时，整个定时器原始累计 CPU 时间为 RV64 16.971 秒、LA64 13.266 秒；扣除后累计墙钟时间为 16.358 / 12.600 秒。全插件回调体合计使用 1.834 / 1.468 个 CPU 秒。原始值同样只有十余秒量级，结论不依赖把大量回调成本扣掉。

事件总量和 `/proc/vmstat` 窗口读数补充说明工作量。定时器频率使用同轮 guest marker 的宿主窗口，缺页计数沿用项目导出的 `pgfault` 口径。

| 指标 | RV64 | LA64 |
| --- | ---: | ---: |
| 定时器调用/宿主秒 | 488.64 | 524.88 |
| pgfault 增量 | 748,464 | 1,550,636 |
| 完整编译诊断耗时/s | 730.89 | 586.49 |
| 整个定时器 CPU / QEMU 进程 CPU 估计值 | 0.584% | 0.510% |

进程 CPU 分母来自串口编译开始/完成包络内 `host.tsv` 的进程 CPU 增量，包含用户态模拟、内核模拟和模拟器其他线程；它不是内核 CPU 分母，不能与旧内核样本占比直接相比。完整编译的诊断耗时也不替代无探针性能计时。两边定时器 CPU 时间 P95 均落在 65.536–131.072 μs 区间，`on_clock_event` 均为 32.768–65.536 μs；这是直方图区间，不是精确分位点。

## 3. 差距判断

本节区分定时器函数的直接处理成本、事件工作量，以及尚未测量的入口与退出成本，避免将局部结果扩大为整个 IRQ 路径的结论。

### 3.1 分段差异

定时器总量 RV64 高 16.0%，但其每秒发生次数更低，仍与此前“编译更久、定时器总量略多，缺页没有膨胀”的观察一致。`on_clock_event` 单次平均仅差 0.077 μs（约 0.24%）；其累计多出的 1.534 个 CPU 秒主要随调用数量增加，而不是平均处理速度显著降低。选中唤醒激活单次平均在 RV64 反而低约 12.9%，本轮不支持把这个深层函数列为 RV64 明显更慢的核心证据。

较明确的局部差异在 `on_clock_event` 之外：分摊到每次定时器调用，RV64 剩余 12.05 μs，LA64 为 7.97 μs。这部分累计差 1.851 秒，占本轮定时器累计差的约 54.7%。边界内包括 `ClockEventFiringTransaction::begin/finish`、时钟采样、deadline 发布、guard 与硬件定时器编程；本轮没有继续拆分这些操作，不能指定其中某一个为根因。

因此应修正此前“主要差距已经集中在 irq_handler”的判断：旧栈显示 IRQ 是采样热点，本轮证明深层 `on_clock_event` 平均成本基本相同，定时器函数直接累计差仅几个 CPU 秒。CPU 秒与端到端墙钟秒不能等同，但这个直接开销量级不足以支撑将此前 [RV64 十二核 Linux 对照](BUILDSTORM-RV12-20261127.md)中约 152 秒的墙钟差主要归到该函数。事件类型、单次处理的工作量和探针对时序的影响仍可能不同，因此这里也不把平均值当作固定指令序列的架构延迟。

### 3.2 尚未覆盖的路径

`timer_irq_handler` 边界不包含体系结构 trap 入口与退出、控制器完成、其他 IRQ 或 IRQ 返回后的调度。定时器行为也可能通过唤醒与调度间接影响编译；当前累计 CPU 时间不能排除这些间接影响，也不能证明余下差距已经找到根因。

此前 [Linux 重复读取实验](LINUX-RV64-IRQ-READ-20261128.md)只给纯 CSR 读取增加了约 0.86%–1.88% 的单次配对耗时，没有等价替换真实读改写和整个 guard。后续优先检查普通分配、内存与调度路径中反复经过的 guard、CPU-local 身份验证和 IRQ 读改写，并单独补 trap 入口/退出与 IRQ 返回调度的边界；不再仅凭旧 IRQ 样本占比判定主要差距。

静态扫描还发现 RV64 定时器机器码包含多处频率读取与 `__udivti3`，进一步 DWARF 核对显示对应的是内联后的 `ClockScale::from_frequency` 初始化冷分支；LA64 保留独立初始化函数。机器码较大和独立调用数量不同不能证明每次 IRQ 都多做了这些除法，冷分支证据保存在 `cold-clock-branches.json`。先前三次 24 字节 memcpy 的记录保持原样，本轮未修复。

## 4. 验证与复现

工具通过真实 QEMU 的已知调用次数校准，再进入冻结内核冒烟和完整官方编译；结果归档保留原始配对统计和全部输入哈希。

### 4.1 工具校准

[`check-irq-duration.py`](scripts/check-irq-duration.py) 复用既有 `calibration.S`，验证外层 10,000 次、嵌套层 10,000 次，以及分别来自外层 20,000 次、嵌套层 10,000 次的叶子调用。普通 RET 和尾调用到调用者继续位置两种校准都通过，且每层剩余 CPU 时间加子层累计时间严格等于该层累计时间。

首次 RV64 冒烟发现普通 RET 不能覆盖 `on_clock_event` 的尾调用路径，工具拒绝该次不完整数据；修正为两架构同一调用者继续边界后，RV64 231 次、LA64 230 次真实定时器调用全部配对。两次正式完整编译均要求入口数等于返回数、直方图计数等于完成数、逐层时间分解一致、所有 CPU 深度为零，并校验核心布局与输入哈希。RV64 的官方 judge 仍按赛制八核给出提示，本轮明确对齐十二核，驱动实际检查十二核；工具链、小构建与完整编译判定均通过。C 插件通过 `-Wall -Wextra -Werror` 编译，Python 脚本通过语法检查，接缝与最终差异检查另见本轮提交记录。未改 Rust，因此不运行 Rust 构建或 Clippy。

### 4.2 复现入口

完整日志位于 `venuos/logs/irq-chain-20261129/`，可审阅归档为 [summary.json](results/irq-chain-20261129/summary.json)，分架构 `durations.json` 是原始逐核路径统计，`paths.tsv` 是调用链表格。归档的 judge 文本仅移除行尾空白，TSV 使用 LF；原始日志和数值记录保留不变。`manifest.json` 保存冻结配置、精确地址与探针哈希，`calibration*.json` 与 `smoke-*.json` 保存校准和冒烟结果。

在仓库根目录、已有冻结输入的环境中，以下按依赖顺序列出本轮工具入口；输出目录必须尚不存在。插件的编译命令、宿主编译器和 glib 版本保存在 `toolchain.json`。

```sh
python3 venuos/scripts/analyze-irq-chains.py \
  --output venuos/logs/irq-chain-20261129/prior-stacks-v2.json
python3 venuos/scripts/analyze-irq-chains.py \
  --output venuos/logs/irq-chain-20261129/prior-stacks-v3.json
python3 venuos/scripts/profile-irq-duration.py --arch rv64 \
  --output venuos/logs/irq-chain-20261129/full-rv64 \
  --plugin venuos/logs/irq-chain-20261129/irq-duration.so
python3 venuos/scripts/profile-irq-duration.py --arch la64 \
  --output venuos/logs/irq-chain-20261129/full-la64 \
  --plugin venuos/logs/irq-chain-20261129/irq-duration.so
python3 venuos/scripts/summarize-irq-duration.py \
  --logs venuos/logs/irq-chain-20261129 \
  --output venuos/results/irq-chain-20261129
```

两次完整编译的耗时只标记为诊断结果，不参与无探针性能中位数或加速收益判断。直方图仅提供二进制区间内的分位数范围，精确单次慢调用的参数与锁等待来源还需要更细的边界探针。
