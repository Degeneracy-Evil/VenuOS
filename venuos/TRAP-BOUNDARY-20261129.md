# BuildStorm trap 与 IRQ 出入口计时

本轮补齐两架构的普通 trap 汇编、Rust 分发、IRQ 返回调度和返回转换计时，并按执行上下文排除被切出期间的其他任务 CPU。RV64 的部分短入口单次确实更慢，但本轮全部 HAL IRQ 累计 CPU 为 47.47 秒，LA64 为 70.29 秒；已测汇编边界合计仅多约 2.40 个 CPU 秒。当前数据仍不支持把整体差距主要归到这些直接成本。IRQ 返回中的恢复等待、普通执行区间及编译关键路径尚需 Linux 同口径参照，根因未定位。

## 1. 入口与调度边界

本轮延续 [定时器函数配对计时](IRQ-CALLCHAIN-20261129.md)，补齐普通 trap 汇编、Rust 分发、IRQ 收尾调度和返回指令的 QEMU 成本。沿用冻结内核与官方工作负载，没有修改生产 Rust、汇编或 memcpy。

### 1.1 实际调用路径

两架构的 [`trap.S`](../components/axcpu/src/arch/riscv64/trap.S) 与 [LA64 trap.S](../components/axcpu/src/arch/loongarch64/trap.S) 都区分内核来源和用户来源。内核 trap 进入 Rust handler；用户 trap 恢复 `enter_user` 保存的内核续体，回到 `UserContext::run_unchecked()` 后再分发 IRQ、系统调用或缺页。不能只测内核 Rust handler 就代表全部用户陷阱。

IRQ 统一经过 [`handle_trap_irq`](../os/arceos/modules/axhal/src/irq.rs)。动作与控制器完成后释放 IRQ-return 抢占保护，可能经 [`context_preempt_exit_irq_return`](../os/arceos/modules/axruntime/src/sync_provider.rs) 和 [`finish_pending_preempt_exit`](../os/arceos/modules/axruntime/src/guard/mod.rs) 进入调度。原 IRQ 续体可能稍后在另一 CPU 恢复；原始入口到返回的墙钟跨度会包含其他任务运行，不能当成 IRQ 自身 CPU 开销。

下图只展开 IRQ 分支，表示计时在哪个任务上下文继续。用户来源的系统调用与缺页在独立的普通内核路径处理。

```mermaid
flowchart TD
  V[普通 trap 向量与保存现场] -->|内核来源| K[架构 Rust trap handler]
  V -->|用户来源| U[UserContext 内核续体]
  K --> I[HAL IRQ 分发]
  U -->|IRQ| I
  I --> D[控制器与 timer/IPI/设备动作]
  D --> P[IRQ 返回抢占检查]
  P -->|直接返回| R[回到原调用者]
  P -->|切换| S[保存原上下文并恢复另一上下文]
  S --> O[另一任务执行 原 IRQ 暂停计账]
  O --> Q[原上下文恢复 继续计账]
  Q --> R
  R -->|内核来源| A[恢复现场与 SRET/ERTN]
  R -->|用户来源| B[普通用户返回准备与 enter_user]
  B --> A
```

[`prepare-trap-boundary.py`](scripts/prepare-trap-boundary.py) 从冻结 ELF 符号与机器指令解析观测点，并保存 `boundaries.json`、`sites.tsv` 和入口反汇编。RV64 ELF SHA256 为 `ffd1120e172b9f8d63ecaea80556b89c6423adccc5c9402c941504f3e02ea749`，LA64 为 `9e05017ca2377cccf7b93901052e799ab226bf58cb1ce3e5b299d1960b32928c`。

### 1.2 CPU 归属与返回覆盖

[`trap-boundary/plugin.c`](probes/trap-boundary/plugin.c) 的 `Context` 以可信内核 `tp` 标识当前执行上下文，`Frame` 保存函数入口 SP、RA 和上下文累计 CPU 值。`context_switch_raw` 最后 RET 前读到恢复后的新 `tp`，转交计账所有者；原上下文暂停增加 CPU 值，恢复后继续。每个 CPU 只使用自己的 `CLOCK_THREAD_CPUTIME_ID` 增量，跨 CPU 恢复不会混减两个宿主线程的绝对时钟。

上下文登记与所有权交接使用宿主互斥锁；普通记账只由当前所有者 vCPU 写。原任务的 `on_cpu` 在原始切换汇编返回后的 switch tail 才清除，因此它不会在上一 vCPU 最后一次计账尚未发布时开始迁移恢复。该锁和统计均在 QEMU 插件内，不改 guest 的锁、IRQ 或调度状态。

LA64 的架构 Rust handler 可以尾分发 IRQ，IRQ-return provider 也可以尾调用慢调度路径。因此 Rust handler 统一量到返回汇编首指令；provider 同时识别普通 RET 和 HAL 调用者中匹配 RA/SP 的继续位置。单看各函数机器码中的 RET 会漏掉这些合法返回。本轮实际冒烟曾拒绝漏配对数据，修正覆盖后才进入正式采集。

返回汇编另分恢复现场和返回转换。`PRIV_RETURN` 从 `SRET/ERTN` 指令前开始，设置逐 vCPU 一次性标志；下一个 TB 执行回调在第一条恢复代码执行前结束计时，覆盖返回 helper、TB 查找及必要翻译。它可能包含立即到来的下一次异常或首块翻译成本，不能当作纯返回指令的硬件延迟。每个 TB 上的条件检查也留下不可完全扣除的探针开销。

## 2. 完整编译观测

两次正式诊断串行运行，各为 12 vCPU、8 GiB、官方 QEMU 10.0.2、NUMA 节点 1，同一组宿主物理核和默认内存策略。每次独立复制标记镜像，并在启动前连续两次检查磁盘宿主缓存驻留为零；完成后校验冻结内核、磁盘和 QEMU 哈希。两架构既有内联与预填页配置差异保持不变。

### 2.1 保存与恢复现场

每段从精确机器指令边界计时，CPU 值扣除可测的 C 回调体开销。微秒数仍含时钟边缘、寄存器同步和 TCG 条件探针的残留成本，尤其不宜把亚微秒段的比值当作实体硬件延迟。

| 边界 | RV64 平均/μs | LA64 平均/μs | RV/LA | RV64 累计 CPU/s | LA64 累计 CPU/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| 内核来源保存现场 | 2.510 | 0.659 | 3.81 | 2.952 | 2.502 |
| 用户来源保存现场并恢复内核续体 | 1.904 | 0.638 | 2.98 | 3.661 | 1.471 |
| 恢复内核现场，不含返回指令 | 1.337 | 0.807 | 1.66 | 1.572 | 3.062 |
| 恢复用户现场，不含返回指令 | 1.457 | 0.849 | 1.72 | 2.803 | 1.958 |
| enter_user 前缀及恢复用户现场 | 1.932 | 1.292 | 1.50 | 3.715 | 2.979 |
| 原始 callee 寄存器切换汇编 | 0.538 | 0.412 | 1.31 | 0.431 | 1.001 |
| 向内核返回：指令前至下一 TB | 0.638 | 0.628 | 1.02 | 0.751 | 2.384 |
| 向用户返回：指令前至下一 TB | 2.488 | 0.898 | 2.77 | 4.785 | 2.070 |

`enter_user` 前缀已包含恢复用户现场，两个相关行不能相加。排除这一重复后，各已测汇编段合计 RV64 17.865、LA64 15.469 个 CPU 秒，差约 2.396 秒；其中还有嵌套 trap 与 Rust 作用域的重叠。原始切换汇编只包含 callee 寄存器交接，不含 FP 准备、地址空间交接和 switch tail。

### 2.2 IRQ 分发与返回调度

函数统计排除同一函数祖先的递归重复；不同函数间仍有父子包含关系。每次平均使用完成调用的上下文 CPU 时间，窗口尾未完成调用另列。

| 作用域 | RV64 次数 | LA64 次数 | RV64 平均 CPU/μs | LA64 平均 CPU/μs | RV64 累计 CPU/s | LA64 累计 CPU/s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 架构 Rust trap handler | 1,173,332 | 3,788,813 | 29.41 | 17.54 | 34.508 | 66.468 |
| HAL IRQ 整体 | 1,412,684 | 3,993,111 | 33.60 | 17.60 | 47.473 | 70.286 |
| 定时器动作 | 402,349 | 354,786 | 49.26 | 43.12 | 19.818 | 15.297 |
| IRQ 返回抢占钩子 | 1,412,684 | 3,993,111 | 7.41 | 4.37 | 10.466 | 17.468 |

HAL IRQ 在 provider 入口处分为前段和返回段。前段含入口保护、控制器和动作分发以及 provider 前的清理；返回段含实际运行的抢占检查、调度、原上下文恢复续体及最后保护退出。

| HAL IRQ 分段 | RV64 CPU/s | LA64 CPU/s |
| --- | ---: | ---: |
| 入口至返回抢占钩子入口 | 35.893 | 50.425 |
| 钩子入口至 HAL IRQ 返回 | 11.579 | 19.861 |

IRQ 返回 provider 的累计墙钟跨度为 RV64 134.807、LA64 127.696 秒，对应实际 CPU 仅 10.466、17.468 秒。这些跨度包含任务切出、其他任务执行、宿主等待和探针时间，多次跨度还可能重叠，不能把二者之差当成端到端损失或可获得的加速。

本轮原始切换共 RV64 800,104、LA64 2,429,036 次，其中被测最外层 IRQ 作用域内为 27,079、46,287 次，约占各自全部原始切换的 3.38% / 1.91%。大多数切换发生在其他普通内核路径，IRQ 返回并不代表全部调度开销。

### 2.3 观测区间 CPU 分配

以下 CPU 秒数跨十二个 vCPU 累计，不能与编译墙钟秒数直接相减。观测内核区间的定义及独立 TLB-refill 边界见第 4.2 节。

| 指标 | RV64 | LA64 |
| --- | ---: | ---: |
| 观测内核区间 CPU/s | 833.239 | 1045.901 |
| 用户/其余执行区间 CPU/s | 2121.215 | 1622.861 |
| 选中顶层作用域 CPU/s | 53.756 | 82.117 |
| 顶层作用域占观测内核区间 | 6.45% | 7.85% |
| C 回调体 CPU/s | 18.339 | 36.960 |
| 完整编译诊断耗时/s | 837.57 | 696.12 |
| pgfault 增量 | 754,206 | 1,605,606 |

将选中顶层作用域和全部已测汇编段扣除后，仍有约 RV64 761.618、LA64 948.315 个 CPU 秒留在其余观测内核执行中。嵌套边界可能被重复扣除，因此这是偏保守的剩余估计，另有窗口与插桩误差；不能把剩余量全部指定给某一个未测子系统。

本轮诊断耗时明显高于前一轮定时器探针的 730.89 / 586.49 秒，新增每 TB 条件探针的扰动不可忽略。C 回调体扣除只消除其中可测部分，不会撤销 TCG、寄存器同步、缓存或调度行为变化，因此这些值只描述本轮插桩环境。

## 3. 实现差异与解释

本轮先判断每条已测路径的直接 CPU 量级，再结合调用类型和代码边界讨论实现疑点，不把跨架构平均值直接当作 Linux 归一化后的原因。

### 3.1 直接成本

RV64 内核入口平均 2.510 μs、LA64 0.659 μs，相差约 3.81 倍；用户来源入口约 2.98 倍，用户返回转换约 2.77 倍。因此“某些 RV64 出入口更贵”有本轮直接计时支持，但调用总量会改变总成本：内核来源入口累计仅多 0.449 个 CPU 秒，全部已测汇编段合计只多 2.396 秒。不能把局部倍数扩大为整体 27% 差距的解释。

HAL IRQ 平均为 33.60 / 17.60 μs，但两边事件分布不同：含嵌套的物理 HAL IRQ 入口共 1,414,414 / 3,998,023 次，定时器动作约占 28.45% / 8.87%。这是混合事件的均值，不能当作同一种 IRQ 的处理速度比。RV64 的 HAL IRQ 直接 CPU 总量反而少 22.813 秒，返回段也少 8.282 秒；当前不支持这些直接路径是 RV64 整体额外耗时的主要来源。

恢复相关墙钟跨度仍值得继续区分，但需要知道关键任务何时可运行、何时真正获得 CPU，以及正常执行其他任务所需的时间。当前数据没有把正常调度等待与异常调度延迟分开，也没有测硬件事件到向量入口的交付延迟，不能据此排除所有 IRQ 间接影响。

LA64 观测内核 CPU 总量更多而端到端更短，RV64 用户/其余执行区间 CPU 更多。累计 CPU 不能单独解释关键路径和并行度，也不能把该用户区间全部当作应用自身计算，因为它还包含相关 QEMU 模拟成本。后续应按 std/core 串行阶段与后段并行编译分窗，取得 Linux/Venuos 同口径的用户/内核 CPU、可运行延迟和关键任务分布，再区分普通分配、内存管理、调度簿记及仿真开销；此前 guard/IRQ 读改写疑点仍是候选，尚未定位为根因。

### 3.2 无探针对照

为避免新增探针主导判断，另用 [`analyze-host-utilization.py`](scripts/analyze-host-utilization.py) 重算此前同 RV64、十二核的 Linux/Venuos 各三轮无探针记录。脚本把 `host.tsv` 的进程 CPU 百分比按串口编译包络内的采样间隔积分；[host-utilization.json](results/trap-boundary-20261129/host-utilization.json) 保存各轮结果与源文件哈希，原始采样和结果复制到 `prior-rv12/`。该组使用优化前的 Venuos 定时器内核，属于独立基线，不能与本轮插桩数据直接相减。

| 三轮各列中位数 | Linux RV64 | Venuos RV64 |
| --- | ---: | ---: |
| 编译墙钟/s | 567.32 | 719.15 |
| QEMU 进程累计 CPU 估计/s | 2011.680 | 2579.961 |
| 采样窗口平均占用核数 | 3.549 | 3.580 |
| 进程 CPU 低于 200% 的区间/s | 365.094 | 435.549 |

Venuos 墙钟高约 26.8%，进程累计 CPU 高约 28.2%，多约 568 个 CPU 秒，平均占用核数接近。这支持继续查找额外执行工作及其关键路径，而不是仅由分配核数或已测 IRQ 直接成本解释差距。进程 CPU 同时包含 guest 执行、TCG helper、翻译和模拟器其他线程，不能全部指定为内核开销，也不能据此排除局部调度或并行度问题。

低占用区间可能包含串行计算、锁等待、I/O 或宿主未调度，阈值没有识别 std/core 等编译阶段。Linux 三轮采样末尾各有约 0.80 / 0.36 / 0.36 秒未覆盖编译包络，未做外推；Venuos 三轮覆盖完整。各列中位数可来自不同轮次，不是可精确相加的墙钟分解。即使这一参照更支持额外执行成本，仍须 Linux/Venuos 同口径路径测量才能确定来源。

### 3.3 静态对照

本地 Linux 6.12.116 的 `arch/riscv/kernel/entry.S::handle_exception` 同样通过 `csrrw tp,sscratch,tp` 区分来源，保存通用寄存器并访问状态、EPC、TVAL 和 CAUSE；返回阶段恢复寄存器和 `sscratch`。Venuos 另有任务头和 CPU-area 间接访问，以及 `UserContext` 保存的内核续体。这些差异提供候选位置，但静态指令数不能代替本轮分段成本，更不能证明 Venuos 比 Linux 慢了多少。

当前 QEMU 10.0.2 的 `target/riscv/insn_trans/trans_rvi.c.inc::trans_fence_i()` 把 `fence.i` 作为无操作并结束 TB，不会因此全量清除翻译缓存。`riscv_cpu_set_mode()` 也明确普通特权级变化不需要 TLB flush；虚拟化模式变化另有处理。不能用“每次返回都全量重译/清 TLB”解释当前测量。Venuos 的用户进入前 `fence.i` 本轮保持不变，且位于 `enter_user` 汇编段之外。

用户返回准备还核对了 [`UserExecutionContext::enter`](../os/arceos/modules/axruntime/src/thread/user_entry.rs) 与 `guard::prepare_user_return`：普通返回先观察待调度状态，必要时调度后重试；`prepare_user_fp_return` 在 RV64/LA64 为空操作，FP 状态交接位于真实切换前的 `prepare_switch_to`。未见每次 trap 都无条件更换硬件根的路径；[`install_hardware_root`](../os/arceos/modules/axruntime/src/thread/address_space.rs) 只在硬件根不同或逻辑 mm 改变时安装，同一 mm 的正确根保留。不同 mm 的切换、TLB 同步及它们对后续用户执行的影响仍需独立计数和对照。

RISC-V 普通 CSR 路径会调用 helper 并结束 TB，LA64 的对应指令和 CPU-anchor 访问方式不同。但此前 [Linux 纯 IRQ 读取注入](LINUX-RV64-IRQ-READ-20261128.md)没有等价替换读改写和完整 guard，因此仍不能把入口中某次状态访问直接指定为全局主因。本轮只记录和量化，不删除同步检查或缓存一致性操作。源码文件摘要保存在 `source-review.json`。

## 4. 验证与边界

完整正式编译成功只是工作负载有效的前提，配对准确、上下文归属和时间守恒另外校验。原始运行日志保留在 `venuos/logs/trap-boundary-20261129/`。

### 4.1 校准与数据完整性

[`calibration.S`](probes/trap-boundary/calibration.S) 在真实 RV64 QEMU 中切换两个协程，完成 200 次上下文交接和 100 次 IRQ 续体恢复。另一上下文执行已知循环，原 IRQ 的 CPU 计账必须暂停；若把原始入口到返回跨度累计给原 IRQ，两个根作用域的 CPU 总量会超过单 vCPU 的观测预算。普通返回和尾调用校准均检查精确完成次数、逐层 CPU 守恒与无剩余帧。

双架构真实内核冒烟覆盖用户与内核来源、返回转换、嵌套 IRQ 和跨 CPU 恢复。正式汇总要求每个上下文的入口数等于完成数加窗口尾未完成数，累计 CPU 等于完成调用 CPU 加未完成帧已用 CPU；父层自身时间加子层时间等于父层累计时间，IRQ 分发段加返回段等于 IRQ 总时间。所有顶层作用域累计值不得超过同轮观测到的内核区间 CPU。C 通过 `-Wall -Wextra -Werror`，Python 脚本通过语法检查；本轮未改 Rust，无需 Rust 格式化或 Clippy。

两次完整编译的全部作用域均闭合，未完成帧均为零。RV64 / LA64 捕获带作用域的恢复 28,399 / 48,543 次，其中跨 CPU 1,800 / 3,416 次。TP 地址可在生命周期结束后复用，因此上下文键数不当作线程数量。

vCPU 区间加 C 回调体为 2972.793 / 2705.722 个 CPU 秒；宿主进程串口编译包络采样估计为 3001.106 / 2770.779 秒，差约 0.94% / 2.35%，还包括模拟器其他线程、idle 处理与窗口差异。逐 vCPU 停止观测滞后最大为 0.827 / 1.521 ms，全部尾部墙钟滞后之和约 4.501 / 11.054 ms。

官方工具链、小构建和完整编译均通过，产物 1,681,000 / 1,714,568 字节。RV64 judge 的八核提示来自原赛制，本轮对齐十二核，驱动严格检查十二核。四个被测函数另经当前冻结 ELF 符号表独立核对地址与长度，记录在 `symbol-audit.json`；入口/返回边界、物理核布局、缓存状态和源码哈希均归档。

### 4.2 范围与复现

`kernel_cpu_s` 是 vCPU 在线程中、从已观测普通 trap 向量到用户恢复 TB 之间累计的 CPU 时间，暂停 guest halt 并扣除可测的 C 回调体开销。它不是 QEMU 全进程时间，也不是读取硬件特权级得出的精确分类。LA64 的独立软件 TLB-refill 向量，以及普通向量前的固件/硬件异常交付成本，没有单独布点；用户区间也可能含这些 QEMU 开销。两个区间的名字不能替代这一实际边界。

窗口停止后，每个 vCPU 在第一个观测点或 idle/resume 回调停止计账；窗口尾墙钟滞后提供保守误差范围。暂停而未返回的作用域按未完成记录，已用 CPU 保留，完成调用平均值不含这些未完成调用。累计墙钟跨度保留调度等待，不能作为 CPU 开销。`plans` 只数独立发出的 `execute_switch_plan` 入口；内联调用不会被它统计，实际切换以原始汇编边界计数为准。

[`summarize-trap-boundary.py`](scripts/summarize-trap-boundary.py) 重算并校验原始数据，导出 [summary.json](results/trap-boundary-20261129/summary.json)、调用链 TSV 与精确边界。逐上下文原始 JSON 以 `boundaries-raw.json.gz` 无损归档，解压 SHA256 必须等于运行清单；judge 文本和入口反汇编只清理行尾空白，TSV 使用 LF。诊断耗时不用于优化加速结论；旧 qperf 与本轮的 QEMU 版本、门限和插桩方式不同，也不能用百分比差直接定量推导采样偏差。

以下命令使用本轮既有冻结输入，输出目录必须不存在。插件编译命令在 `experiment.json` 中，完整工具校准与冒烟摘要一并归档。

```sh
python3 venuos/scripts/profile-trap-boundary.py --arch rv64 \
  --output venuos/logs/trap-boundary-20261129/full-rv64 \
  --plugin venuos/logs/trap-boundary-20261129/trap-boundary-v3.so
python3 venuos/scripts/profile-trap-boundary.py --arch la64 \
  --output venuos/logs/trap-boundary-20261129/full-la64 \
  --plugin venuos/logs/trap-boundary-20261129/trap-boundary-v3.so
python3 venuos/scripts/summarize-trap-boundary.py \
  --logs venuos/logs/trap-boundary-20261129 \
  --output venuos/results/trap-boundary-20261129
python3 venuos/scripts/analyze-host-utilization.py \
  --traps venuos/logs/trap-boundary-20261129 \
  --prior venuos/logs/linux-comparison-rv12-20261127 \
  --output venuos/results/trap-boundary-20261129
```
