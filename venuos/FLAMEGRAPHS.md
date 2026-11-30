# BuildStorm 火焰图采集

`buildstorm-profile.py` 用 qperf 在整个 QEMU 会话内限频采集深栈，并由 `analyze_qperf()`
生成全程、计时段和非计时段三份火焰图。调度、futex 和缺页事件另开短窗口采集，避免全量事件耗尽客户机缓存。

## 1. 数据覆盖

### 1.1 会话与区间

`--mode qperf` 保存启用 MMU 后启动、准备和编译期间的内核 CPU 栈，物理启动地址不在筛选范围内，
输出在 `<output>/<arch>-1/`。
`full/`、`timed/`、`non-timed/` 均包含 `stack.folded`、`flamegraph.svg`、
`resolve.stats.json`、`stack-depth-summary.csv` 和 `leaf-hotspots.tsv`。
顶层保留原有计时段文件名，兼容旧汇总工具；空区间写空 folded 和统计，不生成 SVG。

`window.json` 记录计时段的半开区间。边界来自宿主收到 `BUILDSTORM_BEGIN`、
`BUILDSTORM_COMPILE` 的时刻，减去插件安装消息的接收时刻，存在串口与调度延迟。
现在保留边界附近样本，不再从两端裁掉一秒；非计时段是该区间的补集。
`coverage.json` 只有全部核对成功后才写出，要求如下等式成立。

```text
summary.samples = full.raw_records = full.folded 的权重之和
timed.selected_records + non-timed.selected_records = full.selected_records
```

每个区间还独立核对解码条数与 summary 的一致性，以及 folded 权重与选中样本数的一致性。
`dropped_samples`、`sample_failures` 非零、v3 尾记录损坏、有效计时样本不足或没有多帧调用栈都会使分析失败。
官方脚本超时或缺少编译终点时，不能声称已覆盖完整 BuildStorm。

### 1.2 栈与权重

qperf 的 `callchain=fp` 默认保留最多 256 个物理调用帧，客户机事件流仍受 8 帧布局限制。
分析默认使用 `--no-inline`，仅省略 DWARF 重建的内联帧，不额外记录小函数的 entry/exit，
也不修改编译器优化选项。需要查看内联细节时，对同一原始数据使用 `--include-inline` 重新分析。

SVG 使用 `--min-percent 0`，不因原有 0.3% 显示阈值隐藏窄分支；folded 始终保存全部选中样本。
图宽表示内核采样次数，不是墙钟秒数，不包含用户态 CPU 栈或阻塞时间。
编译器内联、尾调用、无效 FP、不可读栈和异常换栈都可能让物理栈提早结束。
`coverage.json` 中的 `samples_at_depth_limit` 和单帧比例用于检查质量；v3 没有逐样本的解栈结束原因，
零丢失不能证明每条栈都回溯到了线程根部。无法恢复的调用关系不能凭符号名称补造。

## 2. 容量与分层

### 2.1 全程 CPU 采样

`qperf_arguments()` 默认设置全局 19 Hz、256 帧、4096 个待写记录、`callback_stride=256`。
频率是所有 vCPU 共享的宿主时间预算，不是每核 19 Hz。writer 持续写宿主磁盘，队列不会随运行时间增长；
栈地址载荷上限约为 `4096 × 256 × 8 = 8 MiB`，另有结构、分配器和通道开销。
按 3 小时及每条最大约 `64 + 9 × 256` 字节估计，原始记录约不超过 486 MB；实际取决于栈深。

`--freq` 支持 1–1000，`--max-depth` 支持 1–1024，`--queue-size` 支持 1–65536，
`--callback-stride` 支持 1–1048576。这些参数保存到 manifest 的 `qperf_recording`。
扩大队列只能吸收突发，不能解决持续写盘不足；出现丢失应降低频率、排查宿主磁盘或缩短采集，再重新运行，
不要放宽零丢失检查。TB 执行门限会延迟采样机会，结果不是严格等间隔的客户机 CPU 时间。

`V3Records` 逐条严格解码，分析时不再为当前采集链把整个文件装进 `Vec`。
符号缓存最多保存 65536 个指令地址，满后淘汰并重新解析；淘汰不删除样本或物理帧。
`SymbolTables` 在每次解析命令中为冻结 ELF 建立一次文本符号和回退符号索引，后续查询复用索引，
避免每遇到一个新 PC 都重新遍历和排序整张符号表。
DWARF、符号和 SVG 渲染仍需要内存，此上限不是整个分析进程的 RSS 上限。
旧版自动识别入口保留兼容行为，当前录制链明确传 `--strict-v3`，拒绝损坏后回退或输出成功。

### 2.2 热点详细事件

先从全程深栈图确定热点，再用 `buildstorm-windows.py` 在对应阶段采集 CPU、调度和 syscall 联合事件。
`--mode observe` 未给时长时现在默认只采集编译起点后的 30 秒，显式窗口由
`--window-start` 和 `--window-seconds` 指定。窗口仍使用现有 2,000,000 条事件缓存，源端和传输队列也有界；
30 秒不是零丢失保证，突发超限时必须缩短窗口重新采集。

不同窗口来自独立完整编译，不能拼成一次运行的精确时间线，也不能把短窗样本加权外推成全程耗时。
小函数不加逐函数探针；需要等待归因时保留调度与 syscall 边界。分层复用已有入口，
没有建立第二套内核记录器。无插件计分轮仍使用官方 QEMU 10.0.2、官方镜像、RV 8 / LA 12 vCPU 与 8 GiB，
单轮诊断采集只需运行一次；性能比较另按三轮中位数进行。qperf 依赖插件 API v7 的 QEMU 11.1.1，
采集耗时不能当作官方计分耗时。

## 3. 运行流程

### 3.1 构建与采集

先使用 `check-profiling.sh` 构建宿主分析器并验证命令行链路，再通过项目入口构建内核。
`prepare` 冻结内核、符号、官方镜像及探针；新一轮的 `--prepared` 应指向同一份冻结输入。
以下以当前宿主的 LA64 为例，目标目录须不存在。

```sh
bash venuos/scripts/check-profiling.sh
python3 venuos/scripts/buildstorm-profile.py prepare --arch la64 --node 1 \
  --output venuos/logs/flame-prepared
python3 venuos/scripts/buildstorm-profile.py run --arch la64 --node 1 \
  --prepared venuos/logs/flame-prepared --mode qperf --freq 19 --max-depth 256 \
  --queue-size 4096 --output venuos/logs/flame-cpu
```

`prepare` 内部通过 `cargo xtask starry build --config` 构建内核，不因宿主工具回归重新构建客户机。
qperf 插件应已按 [PROFILING.md](PROFILING.md) 与 [QPERF-TUNING.md](QPERF-TUNING.md) 的流程构建。
同一冻结输入的无插件控制轮使用 `--mode control`；详细窗口使用 `--mode observe --window-start 700 --window-seconds 10`。

### 3.2 离线重画与放置

已有完整 qperf 录制可以直接重新分析，无需再次运行 QEMU。`analyze` 读取该目录的
`<arch>-1/result.json`、原始数据、console、summary 及冻结 ELF，先验证冻结文件哈希，
再重写派生图表和覆盖报告。`analysis-status.json` 单独记录离线分析状态，原始运行状态保持原值；
`coverage.json` 保存本次原始采样、ELF、console 和 summary 的 SHA-256。

```sh
python3 venuos/scripts/buildstorm-profile.py analyze --arch la64 \
  --output venuos/logs/flame-cpu --include-inline
```

`host_cores()` 沿用调用进程的 affinity，仅接受 SMT 兄弟全部可用的物理核，
vCPU 与两个辅助核从指定 NUMA 节点租用。逐轮 `affinity.json` 保存实际线程绑定，
工具没有固定的高半区策略。需要临时避让其他任务时，在入口外使用 `taskset` 设置本轮可用集合。
本次验证临时使用 CPU 90–179、node 1，避免与低编号 CPU 上的其他任务碰撞；该放置不作为后续运行要求。

## 4. 验证责任

### 4.1 确定性回归

`check-profiling.sh` 已接入 Venuos CI 的宿主检查。`test_qperf_exports.py` 使用真实 ELF、DWARF、
v3 记录和分析器 CLI，验证区间补集守恒、缓存仅一项时的样本保留、内联详情收起、残缺尾记录拒绝和三份非空 SVG。
旧分析器对 250 条有效样本后的残缺记录返回 0，新严格入口返回非零；此判定不依赖随机复现。

### 4.2 运行证据

真实 QEMU 的采样回归沿用 `tools/qperf/tests/qemu_sample.py`，覆盖 TB/指令、leaf/FP 与门限 1/256。
本次工具验证临时使用高半区 CPU。诊断采集只运行一轮，不声明采样开销下降。

2026-11-22 的八组用户态回归均通过，QEMU 11.1.1 运行在 CPU 150–159。
系统模拟验证使用当前冻结的官方镜像、RV 8 / LA 12 vCPU、8 GiB，执行 32 线程 / 32,000 次 syscall 自检。
`logs/flamegraph-tools-20261122/` 保存双架构 manifest、console、原始采样、SVG、统计和逐线程 affinity：
RV 436 个样本、最深 32 帧，LA 248 个样本、最深 29 帧，丢样和采样失败均为零，解码数量与 summary 一致。
vCPU 分别使用 90–104 和 90–112 的偶数编号，辅助核分别为 106/108 与 114/116；
对应 SMT 兄弟均被整核预留。它们是工具冒烟数据，不是官方编译计时或当前热点结论。

### 4.3 完整负载采集

`logs/flamegraph-single-20261122/` 保存当前源码基线 `1a75182` 构建的 LA64 内核、
官方镜像副本和一次完整负载。QEMU 11.1.1 使用 12 vCPU、8 GiB，外层 `taskset -c 90-179`
只为本轮避让低编号 CPU 上的其他任务；工具默认亲和性保持原有行为。
官方脚本退出 0，`BUILDSTORM_COMPILE` 报告 `ok=true`、`elapsed_s=1722.81`、`bytes=1714568`。
该计时包含采样插件开销，供记录本轮运行条件使用。

`full-la64/la64-1/coverage.json` 核对全部 34,061 条记录，丢样和采样失败均为零。
三份图的 folded 权重与选中记录数一致，计时段与非计时段之和等于全程。

| 区间 | 样本 | 单帧样本 | 最大物理栈深 | 达到 256 帧上限 |
| --- | ---: | ---: | ---: | ---: |
| 全程 | 34,061 | 76 | 42 | 0 |
| 计时段 | 32,584 | 73 | 42 | 0 |
| 非计时段 | 1,477 | 3 | 32 | 0 |

首次导出发现重复建立 ELF 符号表的耗时，保留原始 QEMU 数据后改用一次性索引离线重画。
`analysis-timing.json` 记录三份图及覆盖报告共用时约 3.14 秒；保存的旧输出前 620 条逐字节一致，
双架构既有冒烟数据的完整 folded 输出也保持一致，核对记录见 `symbol-index-validation.json`。
`analysis-initial-status.json` 保留主动中断的首次导出状态，最终 `status.json` 汇总真实负载和成功重画结果。
