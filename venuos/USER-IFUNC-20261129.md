# RV64 用户态 memcpy 分派诊断

本报告保存 2026-11-29 的冻结诊断与单轮负结果；当时的内核、系统库和模拟器条件不能直接替代后续基线。后续跨架构完整编译参照见 [STLBPS 修复对照](BUILDSTORM-STLB-20261130.md)。

同一官方镜像中的 glibc 2.41 在 Linux 与 Venuos 上实际选择了不同的用户态 `memcpy`。Linux 报告非对齐标量访问为 fast，选择 `__memcpy_noalignment`；Venuos 返回 unknown，选择 `__memcpy_generic`。本轮已验证运行时分派与复制内容，同镜像完整编译筛选为 generic 710.40 秒、fast 712.61 秒，没有显示 fast 收益；Linux generic 反向对照也已通过，为 573.97 秒。现有证据不支持它解释主要差距，后续转向 [TLB 失效与 Svvptc 对照](RV64-TLB-20261129.md)。本记录没有修改生产内核。

## 1. 运行时分派

本轮使用此前冻结的 Linux 6.12.116 与 Venuos Sstc 内核、官方 QEMU 10.0.2、12 vCPU、8 GiB，以及同一组 NUMA 节点 1 的独立物理核。诊断镜像由官方 RV64 镜像的私有副本生成，先通过 `e2fsck` 回放待处理日志，再加入探测程序与两份诊断库；官方原始镜像保持不变。

### 1.1 能力与函数地址

[`probe.c`](results/user-ifunc-20261129/probe.c) 直接调用 `riscv_hwprobe`，再通过 `dlsym` 与 `dladdr` 取得该进程真正使用的 `memcpy` 相对库基址的地址。下面数值来自实际进程，未根据源码推测分派结果；完整输出保存在 [Linux](results/user-ifunc-20261129/linux-selection.txt) 与 [Venuos](results/user-ifunc-20261129/venuos-selection.txt) 记录中。

| 项目 | Linux | Venuos |
| --- | ---: | ---: |
| key 5，非对齐标量性能 | 3，fast | 0，unknown |
| key 9，非对齐标量性能 | 3，fast | 0，unknown |
| 官方默认库的实际 memcpy 偏移 | `0x83c90` | `0x83bf6` |
| 强制 generic 的偏移 | `0x83bf6` | `0x83bf6` |
| 强制 fast 的偏移 | `0x83c90` | `0x83c90` |

每个系统的三种选择都通过 1,088 组检查，覆盖源与目标各八种对齐余数，以及零长度、机器字、128 字节和页大小附近的复制；检查返回指针、内容和目标范围外的哨兵。它证明此次探测与所选实现能运行，不替代完整 libc、缺页边界或硬件能力回归。

### 1.2 系统调用边界

[`sys_riscv_hwprobe`](../os/StarryOS/kernel/src/syscall/sys.rs) 经 [`cpu_capabilities::riscv_hwprobe`](../os/StarryOS/kernel/src/cpu_capabilities.rs) 对 key 5、9、10 返回固定零。Linux 的 `hwprobe_misaligned` 汇总在线 CPU 的性能检测结果；此次启动十二个 CPU 均报告 fast。unknown 是保守能力描述，本轮没有证明应在所有平台无条件返回 fast，也没有修改系统调用返回值。

| 系统调用/编号 | Linux 基准与稳定链接 | Linux 可观察语义 | StarryOS 入口与调用链 | 实现结论 | 测试与证据 |
| --- | --- | --- | --- | --- | --- |
| `riscv_hwprobe` / RV64 258，默认 CPU 集合的 key 5、9 | [Linux v6.12.116](https://github.com/gregkh/linux/blob/v6.12.116/arch/riscv/kernel/sys_hwprobe.c) | flags=0、cpusetsize=0、cpus=NULL 时汇总所有在线 CPU；本机返回 fast=3 | `handle_syscall` → `sys_riscv_hwprobe` → 全局架构常量 `cpu_capabilities::riscv_hwprobe`；返回 unknown=0 | 无法确认 | 直接调用已证实性能描述与 Linux 不同；未审查完整参数、错误、掩码及平台探测契约，不作整体兼容性结论 |

官方 `librustc_driver` 的动态符号表也确实导入 `memcpy@GLIBC_2.27`，并依赖 `libc.so.6`，见 [导入记录](results/user-ifunc-20261129/rustc-imports.json)。该差异影响编译器用户库的算法选择，不能由此前仅覆盖内核 `memcpy` 的火焰图占比直接排除。是否足以解释当前完整编译差距，仍需下面的因果对照。

## 2. 因果对照

官方 libc 的 [IFUNC 选择器反汇编](results/user-ifunc-20261129/libc-resolver.txt) 在 `0x7e760` 比较 key 5 的低三位与 3，相等时返回 `0x83c90`，否则返回 `0x83bf6`。该选择发生在用户进程装载/符号解析时，与内核自身的复制实现不同。

### 2.1 隔离变量

两份诊断库均从 SHA256 为 `1e2f982911d11e6c543169c7140740c6eb2967ece4beacf0e9561e35b8f03f12` 的官方 libc 生成。只把 `0x7e760` 的四字节分支替换为 NOP 或跳向原 fast 分支，库的其他字节完全相同。冒烟检查通过 `LD_LIBRARY_PATH` 确认两条分支均可选。完整编译对照将进一步在同一诊断镜像上仅修改系统 libc 的该指令，逐字节核对整张镜像的差异范围，以保证 cargo/rustc 子进程直接加载所选版本；保留原官方脚本与编译输入。

[`ifunc-input.json`](results/user-ifunc-20261129/ifunc-input.json) 保存修改字节、库摘要和诊断镜像摘要。两份库均从镜像读回逐字节核对；实际运行地址又独立证明分支生效。该实验用于定位，不将改动过用户库的耗时视为正式竞赛成绩，也不将单轮筛选称为三轮性能结论。

### 2.2 当前完成范围

双系统冒烟均已完成，原始目录为 `venuos/logs/host-cost-20261129/ifunc-smoke-{linux,venuos}-v2/`。首次副本未先回放 ext4 日志，Linux 启动回放覆盖了注入的 inode；该次退出 126，未计有效样本。修正后的新副本通过，失败目录及原始日志保留。

Venuos 官方默认库的宿主采样与强制 fast 的完整编译已完成；generic 同镜像对照也已通过，Linux generic 反向对照也已通过，为 573.97 秒。两个单轮样本不足以声称稳定收益；双方使用同一 generic 库时仍差 136.43 秒。

### 2.3 完整编译筛选

首个系统 libc fast 筛选已完成，工具链、小构建、完整编译、产物字节及退出判定通过，冻结输入和物理核心也重新核验。实际默认 libc 选择 `0x83c90`，强制 generic/fast 的另外两组内容检查仍通过；[筛选记录](results/user-ifunc-20261129/fast-selection-and-result.txt) 保存实际分派与成功标记。

| 已完成运行 | 编译墙钟/s | 进程 CPU 积分估计/s | 平均占用核数 | 测量条件 |
| --- | ---: | ---: | ---: | --- |
| Linux 官方默认库，实际 fast | 567.93 | 2,037.07 | 3.587 | 宿主 perf 采样 |
| Venuos 官方默认库，实际 generic | 729.09 | 2,595.25 | 3.551 | 宿主 perf 采样 |
| Venuos 系统库强制 fast | 712.61 | 2,562.60 | 3.588 | 无 QEMU 性能插件、无宿主 perf |
| Venuos 系统库强制 generic | 710.40 | 2,575.99 | 3.617 | 无 QEMU 性能插件；JIT 读取在计时段外 |
| Linux 系统库强制 generic | 573.97 | 见归档积分 | 见归档积分 | 无 QEMU 性能插件；JIT 读取在计时段外 |

强制 fast 后相对本轮 Linux 参照仍有 144.68 秒墙钟及约 525.53 个进程 CPU 秒差额，不支持该分派差异单独解释全部 RV64 差距。不同镜像准备与采样条件仍存在，不能把 729.09−712.61 的 16.48 秒直接归因于 memcpy；同镜像 generic 已完成，为 710.40 秒，比 fast 少 2.21 秒；本轮没有显示 fast 收益，不宣称稳定加速。

[fast-host-utilization.json](results/user-ifunc-20261129/fast-host-utilization.json) 保存完整包络积分；串口观察包络为 714.305 秒、guest 计时为 712.61 秒，约 1.69 秒差异属于时钟观察边缘。原始目录为 `venuos/logs/host-cost-20261129/ifunc-fast-screen/`。

## 3. 宿主 CPU 对照

额外执行成本也可能落在 TCG 分派、翻译或软件 TLB 中，因此另以宿主 `task-clock:u` 对完整编译包络采样。该采样使用官方 QEMU，未加载每 TB 执行探针；它不区分生成代码中的 guest 用户态与内核态。每个系统本轮各完成一次完整编译，属于诊断样本，不替代三轮无探针性能中位数。

### 3.1 完整编译结果

两边的工具链、小构建、完整编译、退出状态及 1,681,000 字节产物判定均通过。冻结输入、实际 QEMU 命令、物理核心和原始结果分别归档于 `host-linux-*` 与 `host-venuos-*` 文件；新采样继续复现了此前约 160 秒的 RV64 差距。

| 项目 | Linux | Venuos | Venuos − Linux |
| --- | ---: | ---: | ---: |
| 官方编译墙钟/s | 567.93 | 729.09 | +161.16 |
| 宿主进程 CPU 积分估计/s | 2,037.07 | 2,595.25 | +558.17 |
| 采样用户态 CPU period 合计/s | 1,972.94 | 2,551.64 | +578.70 |
| 样本数 | 195,321 | 252,612 | +57,291 |
| 采样窗口平均占用核数 | 3.587 | 3.551 | -0.036 |

采样 period 是宿主用户态 CPU 的估计，进程积分还含宿主内核 CPU，并有采样、串口包络及边缘误差，二者不能组成精确守恒分解。Linux 的进程采样缺失包络尾约 0.379 秒，未作外推。累计 CPU 差额不是可直接节省的墙钟秒数；平均占用核数接近，支持继续查额外执行工作，同时不能排除局部关键路径或调度延迟。

### 3.2 互斥叶子成本

`analyze.py::classify` 用显式函数名及前缀将宿主叶子分到互斥组；每组只累加叶子 period，不累加调用栈祖先，且全体叶子 period 之和必须等于 perf 总事件量。生成地址未做 guest 符号解析，因此单独保留。以下是本轮实际累计 CPU 秒数。

| 宿主叶子类别 | Linux CPU/s | Venuos CPU/s | 差额 CPU/s |
| --- | ---: | ---: | ---: |
| 生成代码或未知地址 | 871.92 | 1,081.64 | +209.72 |
| TB 分派与状态读取 | 827.95 | 954.73 | +126.78 |
| 已列 MMU/访存 helper | 121.15 | 204.33 | +83.18 |
| 其他 QEMU 函数 | 132.66 | 260.16 | +127.51 |
| CSR helper 本体 | 3.75 | 20.88 | +17.13 |
| 宿主共享库 | 15.52 | 29.90 | +14.38 |

“其他 QEMU”仍包含未被前缀选入的访存、原子操作、跳转缓存及翻译函数，不能把它理解为与这些子系统无关的成本。CSR helper 本体也不包含后续 TB 重新分派、缓存及调度影响，不能用该行排除全部 guard/CSR 间接成本。当前额外 CPU 分散在多个类别，尚未形成单一原因解释。

逐函数差值见 [qemu-leaf-deltas.json](results/user-ifunc-20261129/qemu-leaf-deltas.json)。例如 `cpu_exec_loop` 多约 26.01 CPU 秒，`tlb_set_page_full` 多约 17.80 秒，`get_physical_address` 多约 13.24 秒，`tcg_flush_jmp_cache` 多约 13.74 秒。它们提供继续测量的候选，不能由自耗时直接反推 TLB miss、清空次数或某个 guest 调用者的因果责任。

完整分类、包络及输入摘要保存于 [host-cost.json](results/user-ifunc-20261129/host-cost.json)，逐叶子原始分析以 [JSON gzip](results/user-ifunc-20261129/host-cost-full.json.gz) 无损归档。单独的 Linux 首轮分析和文件摘要继续保留，便于复核恢复审计。

### 3.3 采样验收

采集器主动用 SIGINT 停止 perf，包装脚本首次只接受零退出码，因正常的 `-SIGINT` 返回而误报失败。原始 Linux 记录已正常写完；独立核验文件头、有效数据长度、零丢样、官方成功判定、冻结输入摘要和物理核分配后接受该记录。原失败状态保存在 `initial-host-batch-status.json`，[恢复审计](results/user-ifunc-20261129/linux-perf-recovery.json) 说明了接受依据；未为包装错误重跑有效工作负载。

Venuos 使用修正后的采集器，同样以 SIGINT 正常结束、全部叶子 period 守恒、零丢样，并重新核验冻结输入及物理核心。原始 `perf-window.json` 记录两边实际起止时刻和退出码。计时段边缘由串口观察，Venuos 包络为 730.865 秒、guest 计时为 729.09 秒；该约 1.78 秒误差不能当作额外执行成本。

### 3.4 剩余因果验证

完整编译对照现在使用两张系统 libc 诊断镜像；[system-ifunc-input.json](results/user-ifunc-20261129/system-ifunc-input.json) 记录 libc 文件偏移、对应磁盘偏移，以及对整张镜像流式比较后得到的全部差异字节。两张镜像相对同一基准只在该四字节指令位置不同，文件读回摘要也与冒烟验证的库一致。该检查排除了其他镜像内容变化，但没有预先证明性能收益。

Venuos fast 与 generic 的完整编译均已通过，Linux generic 反向对照也已通过，为 573.97 秒。generic 两轮已在正式脚本前后读取 QEMU 自带 JIT/TLB 统计。读取器已先在真实暂停的 QEMU 中连续读取两次，计数相同，见 [校准记录](results/user-ifunc-20261129/jit-monitor-calibration.json)；正式运行的窗口及读取时刻与编译包络已独立核对，详见 TLB 报告；这些计数覆盖包含未计时预构建的整个官方脚本，partial/elided 不是 TLB miss 数，也没有覆盖所有按页失效。宿主侧观察器另记录新串口行出现的时间，供定位 std/core 与后段编译阶段使用；它只标记输出观察时刻，不把 `Compiling` 行当作某个 crate 的完成时刻。目前的单轮负结果与后续 [TLB/Svvptc 验证](RV64-TLB-20261129.md) 一并记录，已确认的重要失效机制及尚未量化闭合的差距见 TLB 报告。
