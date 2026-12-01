# 缺页并发综合测试与内核火焰图

本轮测试分支 `perf/fault-concurrency-20261201` 上的 `494f1c5`，内核实现为 `1f57cc7`。RV64 和 LA64 启用已有末级表的异页安装及私有文件读窗口，使用相同架构的 Linux 6.12.116 内核做热文件读取对照。官方评测、微基准、内核栈采样和锁计时分别启动来宾。[阶段实现](FAULT-CONCURRENCY-20261201.md#6-异页安装与私有文件读窗口) · [本轮逐次结果](results/fault-profile-20261202/summary.json)

## 1. 正确性与完整构建

宿主增量测试选中 26 个软件包，全部通过。两个架构分别在 SMP QEMU 中执行 Starry 内核测试和用户态回归，覆盖同一末级表和跨表的异页提交与失败撤回、私有文件邻页权限及首次写 COW、跨核权限变更、discard、截断与执行页重新映射。RV64 内核通过 256 项，LA64 通过 259 项，均为零失败、零跳过。[异页安装用例](../os/StarryOS/kernel/src/mm/aspace/lifecycle/leaf.rs) · [私有读窗口用例](../os/StarryOS/kernel/src/mm/aspace/lifecycle/fault_around.rs)

### 1.1 官方 BuildStorm

官方磁盘以快照运行，使用比赛版 QEMU 10.0.2、8 GiB 内存，RV64 与 LA64 分配互不相交的宿主核心。两边均通过工具链检查、小构建和多核完整编译，来宾脚本退出码为 0。表中每架构的本轮和上轮计时各有一次观测。[自动判分脚本](upstream/buildstorm/judge_buildstorm-glibc.py)

| 架构 | vCPU | 宿主核心池 | 上轮（s） | 本轮（s） | 产物（字节） | 自动判分 |
| --- | ---: | --- | ---: | ---: | ---: | ---: |
| RV64 | 8 | 100–119 | 690.61 | 690.99 | 1,681,000 | 180/180 |
| LA64 | 12 | 120–147 | 538.80 | 540.01 | 1,714,568 | 180/180 |

### 1.2 固定工作量

微基准使用 STLBPS 修复版 QEMU 10.0.2、12 vCPU 和 8 GiB 内存。在同一架构上，Venuos 与 Linux 从同一个根盘快照运行同一来宾二进制。每轮先用 `pread` 预热 16 MiB 文件，再建立可读写的私有映射。线程绑定来宾 CPU 0 至 N−1，各读互不重叠的一段，总计 4096 页。计时从放行工作线程到最后一名读者读完；`pgfault` 取自系统级 `/proc/vmstat`，窗口包含线程收尾。各配置独立启动两次，每档六个计时，校验和均为 522240。

| 架构与系统 | 1 线程（ms） | 2 线程（ms） | 4 线程（ms） | 8 线程（ms） | 1 / 8 线程 pgfault |
| --- | ---: | ---: | ---: | ---: | ---: |
| RV64 Venuos | 86.82 | 67.97 | 122.16 | 151.69 | 130 / 137 |
| RV64 Linux | 7.40 | 3.78 | 1.93 | 1.04 | 259 / 259 |
| LA64 Venuos | 110.77 | 66.47 | 108.69 | 119.57 | 131 / 138 |
| LA64 Linux | 2.50 | 1.41 | 1.35 | 1.37 | 258 / 258 |

两个架构的 Venuos 都在两线程时最快。八线程时，RV64 耗时约为同配置 Linux 的 146 倍，LA64 约为 87 倍，缺页次数却只有 Linux 的一半左右。RV64 上轮的八线程中位数为 135.05 ms，本轮为 151.69 ms。两轮测量之间的变化也说明有必要保留逐次结果。两个架构的 Venuos 分别对稀疏窗口单独取进程 `RssFile` 差值。每隔 32 页读取一页时增加 512 KiB，顺序读完整个映射时增加 16384 KiB，两次启动一致。[上轮结果](FAULT-CONCURRENCY-20261201.md#71-同一地址空间的热文件首次读)

### 1.3 映射生命周期

单线程文件探针还分别计时 mmap、首次读取和 munmap。三段合计先在每次启动中求和，再对两次启动取中位数，排除热读校验和 mincore 的时间。相同的 16 MiB 文件既按每页读一个位置，也按每隔 32 页读一个位置。[分段计时程序](experiments/file-read-probes/probe.c)

| 架构与系统 | 密集首次读（ms） | 密集三段合计（ms） | 稀疏首次读（ms） | 稀疏三段合计（ms） |
| --- | ---: | ---: | ---: | ---: |
| RV64 Venuos | 86.88 | 116.35 | 4.55 | 6.30 |
| RV64 Linux | 7.10 | 11.61 | 3.02 | 5.43 |
| LA64 Venuos | 125.29 | 153.00 | 9.21 | 10.96 |
| LA64 Linux | 2.57 | 3.16 | 1.00 | 1.33 |

稀疏读取下，RV64 两套系统的三段合计相差 0.87 ms，LA64 相差 9.63 ms。此处与第 1.2 节使用不同来宾程序和计时边界，逐项比较应在同一张表内进行。

## 2. 同一内核中的缺页开销

RV64 另用同一个可执行内核，对每个新建的私有可写映射调用 `madvise`。普通提示允许在遇到相邻驻留文件页后打开读窗口，随机提示使同样的密集扫描走逐页安装。两种访问均先预热文件，并交错运行 1、8 线程。这样可让代码布局、物理页大小、读顺序和文件内容在两种策略间保持一致。[读窗口判定](../os/StarryOS/kernel/src/mm/aspace/lifecycle/fault_around.rs) · [实际来宾程序源码（gzip）](results/fault-profile-20261202/first-read/workload.c.gz)

### 2.1 策略对照

下表是无插桩内核的首次读，两次启动、每个条件共十二次测量。独立 QEMU 采样器另做六轮每条件的首次读；图中仅选取该条件下从放行工作线程之前到主线程完成回收之后的串口标记区间。

| RV64 条件 | 首次读中位数（ms） | pgfault 中位数 | 内核栈样本 | 火焰图 |
| --- | ---: | ---: | ---: | --- |
| 1 线程，普通 | 86.38 | 130 | 377 | [SVG](results/fault-profile-20261202/first-read/read-1-normal.svg) |
| 1 线程，随机提示 | 125.20 | 4096 | 517 | [SVG](results/fault-profile-20261202/first-read/read-1-random.svg) |
| 8 线程，普通 | 142.21 | 137 | 1032 | [SVG](results/fault-profile-20261202/first-read/read-8-normal.svg) |
| 8 线程，随机提示 | 1393.90 | 4096 | 8060 | [SVG](results/fault-profile-20261202/first-read/read-8-random.svg) |

八线程时打开窗口约快 9.8 倍。普通访问的批次路径 `MmPin::resolve_read_batch` 出现在 617/1032 个物理栈上，其中有 106 个样本停在它直接调用的 `memcpy`。对逐页安装，`TaskSystem::pi_mutex_lock_slow` 出现在 1070/8060 个栈上。物理帧可能包含编译器内联的子调用，具体复制对象还需按 PC 定位。阻塞后未运行的线程不会在 CPU 火焰图中占宽度。[逐窗口、叶子与物理调用者统计](results/fault-profile-20261202/first-read/capture.json)

### 2.2 锁等待与持锁

同一来宾程序另在启用 `venuos-fault-metrics` 的内核上运行。每轮工作线程就绪后开启窗口，所有线程读完并退出后等待窗口截止，再读取直方图和解除映射。内核按 CPU 汇总整个来宾的 stage 记录，另用设备号与 inode 标识数据文件。每个条件有两个独立窗口，下表取两个窗口累计时间的中位数，单位为 ms。多个线程的等待会重叠，累计时间可以超过一次测试的墙钟时间。[内核计时实现](probes/fault-metrics/src/lib.rs) · [完整直方图](results/fault-profile-20261202/first-read/fault-metrics.txt.gz) · [实际启动镜像摘要](results/fault-profile-20261202/first-read/metrics-inputs.json)

| 条件 | plan 等待 | plan 持锁 | apply 等待 | apply 持锁 | 每轮 apply 锁记录 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 线程，普通 | 0.12 | 1.24 | 0.29 | 25.74 | 387 |
| 1 线程，随机提示 | 2.67 | 14.25 | 4.79 | 35.16 | 8191 |
| 8 线程，普通 | 289.86 | 3.00 | 622.11 | 60.77 | 401 |
| 8 线程，随机提示 | 3889.34 | 49.84 | 6922.46 | 147.78 | 8191 |

八个窗口均未记录 `fault_retry`。逐页安装时，八线程的 apply 等待累计 6.92 秒，plan 等待累计 3.89 秒，合计占 `fault_handled` 累计时间的约 91%。打开读窗口后，八线程的 apply 等待仍约为 plan 等待的 2.1 倍。当前 `MmApply` 同时计入叶项准入、元数据提交、独占回退和邻页批次，`MmPlan` 的等待还可能包含在途安装退出。下一步可先拆分这些等待点，确定主要代价来自准入、元数据发布还是批次独占，再选择改动。[单页安装计时点](../os/StarryOS/kernel/src/mm/aspace/lifecycle/leaf.rs) · [批次计时点](../os/StarryOS/kernel/src/mm/aspace/lifecycle/fault_around/batch.rs)

首次启动诊断镜像时，另一配置同时刷新了共享构建目录下的启动文件。来宾载入普通内核并以退出码 10 结束，该次没有生成直方图。表中数据来自重新独立启动的诊断内核，启动前冻结了 ELF、BIN 和 initrd，核对 BIN 的 SHA-256 及控制端点，八个窗口均完整结束。

## 3. BuildStorm 内核栈

qperf 使用 QEMU 11.1.1 的插件接口，直接对当前生产内核采样。完整编译使用 99 Hz，首次读短窗口使用 499 Hz，均由宿主时钟给出全局采样预算，在内核执行点采集帧指针栈。符号解析使用冻结 ELF 的物理函数范围，叶子使用当前 PC，调用者按返回地址减一定位，并核对实际启动入口和链接入口一致。串口标记的宿主接收时间给出近似区间边界，图宽表示该区间中的内核样本数，用户态栈、睡眠等待和墙钟占比另有观测口径。[qperf 参数与区间定义](scripts/buildstorm-profile.py) · [原始记录解码](scripts/analyze-buildstorm-flame.py)

### 3.1 完整编译的热点

两轮诊断运行均完成官方多核编译，产物字节数与第 1.1 节一致，自动判分均为 180/180。编译段只取 `BUILDSTORM_BEGIN` 到 `BUILDSTORM_COMPILE` 之间的记录。两架构的采样失败数、队列丢样数均为零。

| 架构 | 全程内核样本 | 编译段样本 | 未解析叶子 | 最大物理栈深 | 编译段火焰图 | 捕获与统计 |
| --- | ---: | ---: | ---: | ---: | --- | --- |
| RV64 | 95646 | 88727 | 639 | 34 | [SVG](results/fault-profile-20261202/rv64/buildstorm.svg) | [原始样本](results/fault-profile-20261202/rv64/qperf.bin.gz) · [统计](results/fault-profile-20261202/rv64/capture.json) |
| LA64 | 91407 | 85294 | 192 | 35 | [SVG](results/fault-profile-20261202/la64/buildstorm.svg) | [原始样本](results/fault-profile-20261202/la64/qperf.bin.gz) · [统计](results/fault-profile-20261202/la64/capture.json) |

RV64 有 13.05% 的编译段内核样本停在 `memcpy`，其中 2507 个样本的直接物理调用者是 `resolve_read_batch`。LA64 的 `compiler_builtins::mem::memcpy` 占 12.24%，`__SpinOps_acquire` 占 9.78%。在两架构的编译段中，分别有 23.06% 和 32.60% 的栈带有可识别的缺页入口或解析帧。该比例按函数名匹配，内联与物理栈回溯会影响覆盖；样本也不能区分每次复制的源码对象或把所有自旋归到某一把锁。

### 3.2 复核采样

每份 `capture.json` 记录启动镜像、ELF、模拟器、插件及原始记录的 SHA-256，以及绑核、窗口边界和逐 CPU 计数。SVG 可以在浏览器中搜索函数及放大调用子树。与每张 SVG 同目录的同名 `.folded.gz` 保留全部栈的权重。此次按有界函数符号解析 PC，并核对 folded 权重和选中原始记录数相等；无法解析的地址在图中单列。[RV64 函数地址表](results/fault-profile-20261202/symbols-rv64.tsv.gz) · [LA64 函数地址表](results/fault-profile-20261202/symbols-la64.tsv.gz) · [首次读专项原始样本](results/fault-profile-20261202/first-read/qperf.bin.gz)
