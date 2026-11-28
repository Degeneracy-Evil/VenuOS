# RV64 trap 路径复查

本次先归档 Linux 对照、Sstc 与双架构火焰图，再用同一批冻结 ELF、原始栈和独立入口计数检查 RV64。最具体的新疑点是正常定时器返回路径中的三次 24 字节通用复制；其次是重复 IRQ 状态观察在 RV64 QEMU 中结束翻译块的成本。尚未修改这些路径，也没有新的加速结论。

2026-11-29 后续：[调用链配对计时](IRQ-CALLCHAIN-20261129.md)显示 `on_clock_event` 单次平均 CPU 时间两边几乎相同，整个定时器函数累计仅差约 3.38 个 CPU 秒。本文保留历史采样疑点，不能据此认定 IRQ 已解释整体性能差距。

## 1. 证据范围

分析复用 [双架构火焰图报告](BUILDSTORM-FLAME-20261128.md) 的完整编译记录，不启动新的测量实例。源码、机器指令和样本的对应关系用于确定候选位置，不能替代优化后的配对计时。

### 1.1 输入与复现

[`summarize-trap-profile.py`](scripts/summarize-trap-profile.py) 复用原分析器的严格 v3 解码、函数区间索引和入口聚合，重新统计 handler 链、热点 PC 以及复制函数的栈上返回地址。汇总见 [rv64-trap-review-20261128.json](results/rv64-trap-review-20261128.json)，其中保存 ELF、原始样本、窗口与入口输入的 SHA-256。

| 输入 | RV64 | LA64 |
| --- | --- | --- |
| 冻结 ELF SHA-256 | `ffd1120e172b9f8d63ecaea80556b89c6423adccc5c9402c941504f3e02ea749` | `9e05017ca2377cccf7b93901052e799ab226bf58cb1ce3e5b299d1960b32928c` |
| 编译窗口内核样本 | 97,216 | 112,501 |
| 采样 QEMU | 11.1.1 / API v7 | 11.1.1 / API v7 |
| 入口计数 QEMU | 官方 10.0.2 / API v4 | 官方 10.0.2 / API v4 |
| 虚拟机 | 12 vCPU / 8 GiB | 12 vCPU / 8 GiB |

原始输入保留在本地 `venuos/logs/flame-20261128/{stacks,entries}`。重新聚合可执行 `python3 venuos/scripts/summarize-trap-profile.py --output venuos/results/rv64-trap-review-20261128.json --disassembly venuos/logs/repo-organize-20261128/disassembly`。反汇编仅作为本地核查产物，不加入版本库。

### 1.2 比较约束

qperf 按全局宿主时钟预算在内核执行点采样，不是各 vCPU 的 CPU 时钟采样。文中的百分比均以各自编译窗口内核样本为分母；不能当成完整 BuildStorm 墙钟占比。入口次数来自另一轮插桩运行，不能拿采样时间当量除以次数得到单次延迟。

RV64 使用较大的 LLVM 内联预算和单代码生成单元，LA64 没有相同的额外内联预算；现有运行也没有强制相同内存绑定策略。因此下面称为“当前 RV64 编译产物的疑点”，不把差异全部归因于 ISA。TB 入口采样还会使 CSR 之后的指令承接样本，单个 PC 的命中数不能直接当作该指令的执行时间。

## 2. 事件组成

`riscv_trap_handler` 和 `loongarch64_trap_handler` 的包含样本反映整个下游调用链。比较它们时，必须同时看自身样本与事件种类，避免把调度、唤醒和内存复制都解释成体系结构入口保存的成本。

### 2.1 入口与样本

重新聚合得到的 handler、IRQ 和定时器数据与原火焰图一致。下表入口次数只表示独立计数运行中的机器函数入口命中。

| 指标 | RV64 | LA64 |
| --- | ---: | ---: |
| kernel trap handler 入口 | 1,123,242 | 3,562,816 |
| kernel trap handler 包含样本 | 36,036 / 37.07% | 24,286 / 21.59% |
| kernel trap handler 自身样本 | 297 / 0.31% | 175 / 0.16% |
| `handle_trap_irq` 入口 | 1,336,301 | 3,745,303 |
| `handle_trap_irq` 自身样本 | 1,097 / 1.13% | 270 / 0.24% |
| timer handler 入口 | 370,864 | 342,538 |
| IPI handler 入口 | 912,862 | 3,347,880 |
| syscall handler 入口 | 939,033 | 496,795 |

总入口数的差异主要受 LA64 多出的 IPI 影响；RV64 的定时器和 syscall 入口反而更多。两种事件组合不相同，现有计数不能证明“同一种 trap 在 RV64 上平均慢多少”。

### 2.2 下游归属

在包含 kernel trap handler 的样本中，RV64 有 29,432 个、LA64 有 20,063 个同时包含 `timer_irq_handler`，分别约占该链的 81.67% 和 82.61%。IPI 对应的样本只有 137 和 334。当前值得优先检查的是定时器触发的调度和唤醒路径。

这里的架构 handler 只覆盖 kernel-origin trap；用户态陷入经 `UserContext::run_unchecked` 返回用户任务循环，不是全部 syscall、缺页都进入上述 C handler。它们的自身样本也不包含独立汇编入口、返回段的全部成本。`KernelTrapFrame`、`handle_trap_irq` 与用户态事件统计不能混为一个总事件桶。

## 3. 正常路径的小对象复制

[`park::on_clock_event`](../components/ax-task/src/thread/current/park.rs) 在处理时钟事件后计算下一次调度 deadline，并把 `SchedulerDeadlineUpdate` 放入 `TaskClockEventOutcome`。当前 RV64 产物在这个返回过程中生成了连续三次通用 `memcpy`，是可以直接定位的候选。

### 3.1 三处相邻调用

冻结 RV64 ELF 中，`on_clock_event` 在 `0xffffffff8059870c` 调用 `update_scheduler_deadline_publication_in_base`。成功分支随后经过以下三次复制；长度参数 `a2` 都是 `0x18`，目的或源地址包含未按八字节对齐的栈位置。

| 调用指令地址 | 栈上返回地址 | 源 → 目的 | 长度 | memcpy 叶子样本 |
| --- | --- | --- | ---: | ---: |
| `0xffffffff80598892` | `0xffffffff80598896` | `sp+0x148` → `sp+0x17f` | 24 B | 740 |
| `0xffffffff805988a8` | `0xffffffff805988ac` | `sp+0x17f` → `sp+0x107` | 24 B | 648 |
| `0xffffffff805988b6` | `0xffffffff805988ba` | `sp+0x107` → `s10` 返回缓冲区 | 24 B | 536 |

三处合计 1,924 个样本，占 RV64 全部内核样本的 **1.98%**，覆盖这批栈中直接归到 `on_clock_event` 的全部 memcpy 样本。采样返回地址本身只提供候选调用点；这里已经逐一核对前面的实际调用指令、`a2` 长度以及源和目的寄存器，不能把所有恢复的 RA 都自动认作直接调用。

`0xffffffff805988a8` 的 DWARF 内联链落在 `Result<SchedulerDeadlineUpdate, TaskError>::branch` 和 `park.rs:320`，第三处也落在 `park.rs:320`。对应源码是 `next_scheduler_deadline_update(...)?`，而 `owner_deadline.rs` 的 `SchedulerDeadlinePublicationOutcome::update()` 把 Changed/Unchanged 的正常载荷取出，`runtime/clock.rs` 的 `SchedulerDeadlineUpdate` 保存 generation 与可选 deadline。

这条链已经确认是正常成功路径：被调函数在成功返回时写入外层结果标记零；调用者在 `0xffffffff8059871c` 检查零后进入第一处复制。第三次复制后，`0xffffffff805988d4` 起继续写入 `TaskClockEventOutcome` 的其他字段并返回。另一个返回分支在 `0xffffffff8059886e` 写入错误标记二，控制流与这三处复制分离。

通用 `memcpy` 本身包含函数序言、栈保护和对齐处理。24 字节且经过未对齐中间栈槽的复制，值得尝试通过局部结果构造或内联边界减少搬运。**1.98% 不是预计墙钟收益，也不是已经证明可全部消除的成本**；是否减少指令、是否改变事件频率以及最终收益都要由独立候选证明。

### 3.2 周边代码生成

`on_clock_event` 的 RV64 物理函数体是 20,912 B，LA64 是 12,120 B；自身样本分别为 3,429 / 3.53% 和 1,907 / 1.70%。这支持继续检查编译产物，但内联边界和函数体大小不同，不能按物理函数自身样本直接推导同一逻辑函数的单次成本。

LA64 也有小对象复制，例如 `on_clock_event` 中返回地址 `0xffffffff80419c7c` 对应一次 80 B 的 `OwnerRqTxn` 搬运，采到 348 个样本；并非 LA64 没有 memcpy。RV64 唤醒路径在 `activate_waking_thread_locked` 的 `0xffffffff804e28cc` 还有一次 72 B 复制，返回地址 `0xffffffff804e28d0` 对应 573 个样本，可作为下一层候选。相邻的其他恢复 RA 必须继续核对指令，不能不加区分地相加为同类复制成本。

## 4. 体系结构边界

共享的 guard 和调度代码在两种模拟后端上不一定具有相同成本。检查重点是已编译的重复寄存器访问，以及架构保存代码是否确实执行了源码表面看起来昂贵的操作。

### 4.1 CSR 与 IRQ 状态观察

[`guard::enter_irq`](../os/arceos/modules/axruntime/src/guard/mod.rs) 当前先调用 `irqs_enabled()` 再关闭 IRQ；`with_current_cpu_pin()` 又观察一次状态，必要时关闭和恢复。HAL 的 `with_observed_irq_entry()` 在 IRQ guard、抢占保护、hardirq 记账、分发和退出之间多次经过这些共享边界。冻结 RV64 的 `on_clock_event` 在 `0xffffffff80594e7c` 和 `0xffffffff80594e84` 也能直接看到相邻的两次 `csrr sstatus`，第二次依赖前一分支结果。

本地官方 QEMU 源码 `~/opt/src/qemu-10.0.2-la-patchJuly142025/target/riscv/insn_trans/trans_rvi.c.inc` 的 `do_csrr()` 调 helper 后进入 `do_csr_post()`，结束 TB 并返回主循环；11.1.1 对应 `target/riscv/tcg/insn_trans/trans_rvi.c.inc` 保持这一行为。LA64 的 `trans_privileged.c.inc::check_csr_flags()` 则只在写入时应用 `CSRFL_EXITTB`，`csr.c` 中 CRMD 使用这个标记，普通 CRMD 读取可直接生成字段加载。

因此重复 IRQ 状态观察可能在 RV64 TCG 中被放大，这是有实现依据的候选。现有采样不能量化每次 TB 退出或 CSR 的成本，也不能把全部 1.13% 的 `handle_trap_irq` 自身样本归给 CSR。后续修改必须保留旧 IRQ 状态、禁止迁移的 pin 生命周期、嵌套 guard、抢占与退出调度的原有协议。

### 4.2 已降级的假设

`KernelTrapFrame::snapshot()` 源码按值返回寄存器图像，但冻结 RV64 的普通 IRQ 分支在 `0xffffffff800c0c50` 起只加载构造 `InterruptedContext` 所需的几个字段；没有在这个分支中生成整帧 memcpy。`TrapFrame` 只含通用寄存器、PC 和状态字，不含浮点寄存器镜像。不能据此声称每次 trap 都复制整套 FP 寄存器。

RV64 handler 结束时确有 `csrr sstatus` 同步 FS 状态；这与复制 FP 镜像不同，不能在没有上下文状态证明时删除。用户返回的无条件 `fence.i` 也确实存在，但官方 QEMU 把它实现为结束 TB，而非清空整个翻译缓存。[既有性能记录](MOSSOS-PERFORMANCE.md) 第 12 节的替代机制曾退化并撤回，第 85 节也已撤回条件 IRQ 入口。应保留这些负结果，不能把旧实验重新描述成未经尝试的新方案。

## 5. 后续验证边界

本轮只整理仓库和检查疑点；生产内核保持刚归档的 Sstc 实现。优先顺序根据具体机器指令和样本归属确定，不把火焰图百分比当成优化承诺。

### 5.1 优先验证 IRQ 读取

后续用户要求优先对比 Linux RV64 的重复 IRQ 状态读取，并在 Linux 中临时注入重复读取验证影响；三次 24 B 复制仅保留记录，不直接修复。该项继续记录在 [Linux IRQ 读取对照](LINUX-RV64-IRQ-READ-20261128.md)，不把 1.98% 内核样本占比提升为主要差距的解释。

### 5.2 收益与语义证明

候选收益应使用官方 QEMU 10.0.2、同核串行冷盘和同一十二核配置做 A/B，采样与事件计数继续分开。除完整 BuildStorm 墙钟结果外，复核 timer、IPI、syscall 和缺页次数，区分减少处理成本与改变事件数量。必要验证覆盖 deadline 发布、定时器、抢占、IPI 与 SMP；同步协议没有被证明等价之前，不以减少 CSR 或锁操作作为完成条件。
