# Linux RV64 IRQ 状态读取对照

Linux 确实也有重复 IRQ 状态访问，Venuos 的纯读取次数则约为 Linux 的 32 倍。但本轮循环和分散内联三组单次配对只观察到 0.86%–1.88% 的耗时增量，没有复现此前约 27% 的差距。实验不支持将纯读取指令本身作为主要解释；真实读改写和整个 guard 路径仍未被等价替换。Venuos 的生产实现保持不变；先前三次 24 字节 memcpy 的 1.98% 内核样本占比只保留记录，按用户要求不直接修复。

## 1. 实现差异

源码基于此前 BuildStorm 参照使用的 Linux 6.12.116，而不是另外选择一个配置更快的 Linux。原始树位于 `~/opt/src/linux-6.12.116-rv/linux-6.12.116`；用原 `vmlinux` 重新导出的 Image 与已冻结参照内核逐字节相同，能够用该 ELF 核对实际机器指令。

### 1.1 IRQ 原语

Linux 的 `arch/riscv/include/asm/irqflags.h` 使用单条 CSR 操作完成保存并关闭 IRQ。Venuos 的底层原生保存也已经使用单条 `csrrci`，差别需要继续往共享 runtime 与 guard 层检查。

| 操作 | Linux RV64 | 当前 Venuos RV64 |
| --- | --- | --- |
| 读取 IRQ 状态 | `arch_local_save_flags()` 读取 `sstatus` | `irqs_enabled()` 读取 `sstatus` |
| 保存并关闭 IRQ | `arch_local_irq_save()` 使用 `csr_read_clear()` | `save_and_disable_irqs_native()` 使用 `csrrci` |
| 无条件关闭 IRQ | `arch_local_irq_disable()` 清除 SIE | `disable_irqs()` 清除 SIE |
| 获取当前任务 | `get_current()` 直接返回 `tp` | 由运行模式与 CPU-local 契约控制 |

Linux 原始 ELF 的 `_raw_spin_lock_irqsave` 在 `0xffffffff8099869e` 执行 `csrrci s1,sstatus,2`，之后直接通过 `tp` 更新抢占计数，并调用 `do_raw_spin_lock`。不能把 Venuos 的底层保存原语误写成仍然需要两条 CSR 指令；相关实现见 [`interrupt.rs`](../components/axcpu/src/arch/riscv64/interrupt.rs)。

### 1.2 重复观察的来源

Linux 同样存在重复读取：`irqs_disabled()` 每次通过 `arch_local_save_flags()` 读硬件；开启 `CONFIG_DEBUG_VM_IRQSOFF` 时，`VM_WARN_ON_IRQS_ENABLED()` 也会读取。当前参照配置启用了这一 VM 检查、`CONFIG_DEBUG_SPINLOCK` 与 `CONFIG_DEBUG_ATOMIC_SLEEP`；`kernel/sched/core.c::__might_resched()` 的常规返回条件包含 IRQ 状态观察。配置关闭了 `CONFIG_PROVE_LOCKING`，所以 `kernel/entry/common.c` 中受 PROVE_LOCKING 保护的 syscall 退出检查不会进入产物，不能算成每次 syscall 的固定读取。

Linux 的原生字宽 `this_cpu_read` 通过 `asm-generic/percpu.h` 关闭抢占，利用 `current_thread_info()->cpu` 查找偏移；部分 per-CPU 修改操作则会保存和恢复 IRQ。这说明 Linux 也有嵌套 IRQ 操作，不能仅从函数名判断其硬件访问数量。

当前产物的 `percpu_counter_add_batch` 是一个直接例子：`lib/percpu_counter.c` 外层 `local_irq_save()` 之后，快路径调用的 `this_cpu_add()` 又通过通用实现保存 IRQ。反汇编在 `0xffffffff8049200a` 与 `0xffffffff8049203a` 各有一条 `csrrci`，后面有两次 `csrs sstatus` 恢复。两个清除位置分别执行 3,660,265 与 3,400,763 次；Linux 并没有完全避免已经关中断后的嵌套保存。

Venuos 的 [`guard::enter_irq`](../os/arceos/modules/axruntime/src/guard/mod.rs) 则先读取状态、关闭 IRQ，再进入 `with_guard_state_mut()`；其 `with_current_cpu_pin()` 又检查一次状态。其他 guard、抢占和 CPU-local 边界也可能重复经过这一观察。是否足够频繁、是否足够昂贵，需要分别计数和计时。

### 1.3 QEMU 模拟路径

官方 QEMU 的 `target/riscv/insn_trans/trans_rvi.c.inc::do_csrr()` 调用读取 helper 后进入 `do_csr_post()`，结束 TB 并返回主循环，即使只是读取 `sstatus`。新增的合法状态读取本身不会生成 guest trap，因此不能通过 trap 次数判断是否付出了这部分成本。

Linux 注入对照测量的是额外 guest 指令、CSR helper、TB 退出以及由执行时间变化引起的影响。它不等于实体处理器的 CSR 延迟，也不直接等于体系结构 trap 入口耗时；逐次 IRQ 延迟仍不由这里的计数推导。

## 2. 实验设计

实验分开回答“实际执行了多少次”和“额外读取会增加多少耗时”。所有完整编译使用十二核、8 GiB、官方 QEMU 10.0.2，并复用此前 NUMA 节点 1 的同一组物理核心。

### 2.1 原始内核指令计数

[`irq-reads/plugin.c`](probes/irq-reads/plugin.c) 只统计内核高地址范围中的 `sstatus` CSR 指令，按纯读取、纯写入与读改写分类，并保留每个 PC 和每个 vCPU 的次数。它不读取 guest 寄存器，不把固件或用户态指令计入内核数据；CSR 指令在执行前被计数，不是耗时采样。

这里按指令编码的语义分类，不假定三类操作具有相同的 QEMU 成本。“纯写入”也不表示模拟器内部完全不读取旧状态；寄存器来源的读改写即使运行时掩码为零，仍保留在读改写类中。

计数沿用原有独立诊断盘与 T0/T1 附近的 guest marker，工具入口为 [`profile-rv64-irq-reads.py`](scripts/profile-rv64-irq-reads.py)。Linux 使用原始参照内核，Venuos 使用已验证的 Sstc 冻结内核；计数轮耗时只用于诊断，不当作性能结果。

额外核对了镜像内 `/glibc/buildstorm_testcode.sh` 与仓库参考脚本：两者仅 START/END 组名的 `buildstorm-glibc`/`buildstorm` 字符串不同，实际编译代码完全一致。循环与内联计时均直接执行原始镜像内脚本；诊断盘只增加标记与窗口外统计。

插桩可能改变调度、中断和争用行为，因此这些总数用于选择注入量级，不能当作无探针运行的精确次数，也不拿它们与另一轮墙钟耗时相除，推导单次 CSR 延迟。

[`calibration.S`](probes/irq-reads/calibration.S) 在真实官方 QEMU 中固定执行纯读取、纯写入和读改写各 10,000 次，三类计数均准确匹配。Linux 十二核 marker 冒烟也通过。跨核结束标记关闭 active 后排空在途回调，再写出快照。

### 2.2 Linux 重复读取注入

[`linux-6.12.116.patch`](probes/irq-reads/linux-6.12.116.patch) 只应用于本地独立副本，不改原始 Linux 树。在 `arch_local_irq_save()` 和 `arch_local_irq_disable()` 已关闭 IRQ 之后，插入 `venuos_irq_read_probe()`；保存的 flags、锁协议、抢占状态与原有恢复路径保持原语义。

启动参数 `v_irq_probe=csr:N` 每次执行 N 条额外的 `csrr t0,sstatus`，`nop:N` 执行 N 条四字节 nop。两者使用同一 Image、相同钩子、内存读取和循环结构，循环主体均为“被测指令、减一、条件跳转”。不只比较“有钩子”和“没有钩子”，以免把调用、溢出保存与循环的成本都算给 CSR。

`csr` 和 `nop` 计时模式关闭调用计数；`count:0` 仅供单独诊断，在 per-CPU 初始化完成后于 IRQ 排除下更新本核计数。三种模式的启动和 proc 输出已验证；初次冒烟发现 `init=/bin/sh` 尚未挂载 proc，补齐驱动侧挂载并严格检查十二核快照后重新通过，没有把缺失统计当成通过。

### 2.3 冻结与运行

[`linux-irq-read-experiment.py`](scripts/linux-irq-read-experiment.py) 为每轮复制官方原始磁盘，连续两次确认宿主页缓存驻留为零，再经 QMP 绑定核心。它执行原官方脚本，验证工具链、小构建、完整编译、产物大小和退出状态，并在运行前后检查磁盘、内核和 QEMU 摘要。

独立构建沿用原 GCC 11.2.1 与 Linux 配置。Kconfig 仅更新了未启用 Linux Rust 支持时记录的 `CONFIG_RUSTC_VERSION`，由 109901 变为 110000；实际 C、体系结构、内存和调试功能配置均一致。完整配置差异及原始 ELF 重新导出的校验保留在本地证据中。

## 3. 结果归属

完整结果完成后，按原始内核访问次数、受控读取剂量和对应 nop 耗时分别记录。纯读取总数还可能包含浮点状态观察等用途，不能不核对 PC 就把每次 `sstatus` 读取都叫作 IRQ 检查。

### 3.1 实际访问次数

两边完整编译计数均已通过官方负载判定，产物均为 1,681,000 字节。原始记录位于 `venuos/logs/linux-irq-read-20261128/`，包含逐核数据及求和校验。Venuos 的访问频率确实更高，差异存在于整个内核，不能仅用 kernel trap handler 的入口次数衡量。

| 指令语义 | Linux | Venuos | Venuos/Linux |
| --- | ---: | ---: | ---: |
| 纯读取 | 16,146,147 | 516,742,274 | 32.00 |
| 纯写入 | 3,668,551 | 4,581,396 | 1.25 |
| 读改写 | 54,633,051 | 712,319,824 | 13.04 |
| 总计 | 74,447,749 | 1,233,643,494 | 16.57 |

纯读取差额为 500,596,127 次，总指令差额为 1,159,195,745 次。按 Linux 立即数清除 SIE 的 22,684,215 次选择剂量，分别相当于每个注入位置增加 22.07 次纯读取、51.10 次任意类型访问，因此本轮选取 23 和 52 两个整数剂量。52 次纯读取只用于总数量级的敏感性检查，并不把真实读改写替换为等成本操作。

Linux 最多的纯读取位置是 `__might_resched` 的 `0xffffffff8003aac2`，共 7,595,961 次；随后是 `__mod_memcg_lruvec_state` 的 `0xffffffff801caee0`，共 4,375,183 次，以及 `__count_memcg_events` 的 `0xffffffff801cd7bc`，共 2,267,645 次。它们合计约占纯读取的 88.19%，确认当前 Linux 也频繁经过调试和记账路径中的 IRQ 检查。

`CSRRCI sstatus,2` 共执行 22,684,215 次，可作为 IRQ-save/disable 注入位置执行量的近似参照。该总数还需结合 PC 判断是否存在没有经过 C 原语的直接汇编清除，不能把它无条件当作实验函数的精确调用次数。

Venuos 的几个高频位置已由冻结 ELF 核对，分配器路径的内联链经过 `irqs_enabled → enter_lock_preempt → context_preempt_enter → context_enter`。分配器相关物理函数合计有 183,575,589 次纯读取与 367,151,180 次读改写，约占全部 status 指令的 44.64%。[`buddy_slab.rs`](../memory/ax-alloc/src/buddy_slab.rs) 的全局 heap gate 与 per-CPU slab 都经过 IRQ-safe 锁，说明重复观察广泛存在于普通内核堆操作中。

| 读取 PC | 所在物理函数 | 指令执行次数 |
| --- | --- | ---: |
| `0xffffffff80583ed0` | `PiMutexAlgorithm::lock_contended` | 78,419,313 |
| `0xffffffff8001d53e` | `GlobalAllocator::alloc` 闭包 | 50,899,669 |
| `0xffffffff8002248c` | `GlobalAllocator::dealloc` | 50,753,416 |
| `0xffffffff8001e0ae` | `PercpuSlab::alloc` | 49,604,139 |
| `0xffffffff8001f5f6` | `PercpuSlab::dealloc_local` | 28,099,323 |

这些是 PC 执行次数，不是函数入口次数。循环、调度恢复和内联都可能使两者相差很大；也不使用另一轮入口计数倒推本轮单次调用延迟。

### 3.2 受控耗时

计时使用 `nop:23 → csr:23 → csr:52 → nop:52` 的串行顺序，每轮重新启动并使用冷盘。四轮均通过官方负载判定，产物均为 1,681,000 字节，计数器为零且未加载 QEMU 插件。差值取 CSR 减同剂量 nop。

| 每次额外指令数 | nop / s | CSR / s | 增量 / s | 增量比例 |
| --- | ---: | ---: | ---: | ---: |
| 23 | 566.69 | 571.55 | 4.86 | 0.86% |
| 52 | 565.00 | 571.43 | 6.43 | 1.14% |

23 次组的宿主累计 CPU 时间从约 2,005.12 CPU 秒变为 2,024.08 CPU 秒，增加约 18.96 CPU 秒；52 次组从约 2,006.75 变为 2,059.01，增加约 52.26 CPU 秒。这是按宿主编译窗口积分的 QEMU CPU 占用，包含模拟、内核和忙等，不是 guest 的指令延迟。52 次组的平均占用由 3.55 核变为 3.60 核。

包围整个官方脚本的快照中，两组的缺页增量差异都小于 0.03%，产物大小一致。23 次组 timer IRQ 由 530,035 变为 535,303；52 次组由 530,167 变为 543,760。快照包含工具链检查与小构建，不伪装成精确 T0/T1 内的事件数。

每个剂量只有一次配对；4.86 和 6.43 秒与此前 Linux 多轮的几秒波动同量级，不能据此声称稳定的 0.86% 或 1.14% 单独贡献。当前循环注入没有复现此前约 150 秒、约 27% 的系统差距。

### 3.3 分散内联验证

循环探针反复执行同一处读取，原始 Venuos 的指令则分散在多个物理函数中。为检查这一局部性差异，[`build-linux-irq-inline.py`](scripts/build-linux-irq-inline.py) 在各 IRQ-save/disable 位置直接插入 23 个四字节标记，并强制内联相应原语，不经过额外 C 函数或循环。

内核只编译一次，再将可执行段中的标记替换为 `csrr t0,sstatus`，分别生成 nop 和 CSR 两个 ELF/Image。模板声明 `t0` 与 memory clobber，所以派生的 CSR 指令不会破坏编译器保留的活值。已确认 1,440 组、共 33,120 个静态指令位置；两种 Image 除这些指令字节外完全一致。该数量是静态插入位置，不是编译窗口内执行次数。

两轮分散内联计时均通过完整官方负载判定，仍使用相同十二核绑定和原始镜像。差值取 CSR 减 nop。

| 每个位置的额外指令数 | nop / s | CSR / s | 增量 / s | 增量比例 |
| --- | ---: | ---: | ---: | ---: |
| 23 | 565.40 | 576.05 | 10.65 | 1.88% |

宿主累计 CPU 时间由约 2,023.88 CPU 秒变为 2,057.64，增加约 33.76 CPU 秒；平均占用分别为 3.58 与 3.57 核。该组排查了单一热循环的局部性问题，仍没有观察到接近此前约 150 秒的墙钟增量。

每个版本同样只有一个完整样本，不能把 1.88% 当作已经确认的稳定贡献。读取仍按组放在 IRQ 排除之后，真实 Venuos 中的中间指令、锁保护范围和调度交错均不同；结果不能替代 Venuos 减少观察的反向 A/B。

## 4. 证据与复现

本批采集从 2026-11-28 延续到 2026-11-29，目录名沿用开始日期，实际时间由运行记录保存。原始数据和派生镜像保留在本地日志目录，仓库只归档工具、统计及核验信息。

### 4.1 输入校验

机器汇总为 [summary.json](results/linux-irq-read-20261128/summary.json)，完整指令记录为 [Linux](results/linux-irq-read-20261128/linux-csr-counts.json) 与 [Venuos](results/linux-irq-read-20261128/venuos-csr-counts.json)，真实 QEMU 校准命令和结果为 [counter-validation.json](results/linux-irq-read-20261128/counter-validation.json)。汇总保留冻结内核、QEMU、磁盘、插件与脚本哈希，以及精确核心绑定和全部有效耗时。

原始 Linux ELF 重新生成的 Image 与此前基线相同；每个被计数 PC 的四字节指令均与对应 ELF 匹配。循环补丁在临时目录重新应用后逐字节还原本次测量源码。内联镜像的模板和 CSR 版本只在指定指令处有字节差异，用 SHA-256 区分派生输入。原始 Linux 输入哈希和 Venuos Rust 源码均保持不变。

### 4.2 运行入口

复测必须选择新的输出目录，保留本轮原始数据。循环实验先将 Linux 源码复制到独立目录、应用 `linux-6.12.116.patch`，沿用原配置和 GCC 构建 Image，再用驱动按指定剂量运行。

```sh
python3 venuos/scripts/linux-irq-read-experiment.py \
  --kernel-tree venuos/logs/linux-irq-read-20261128/linux \
  --output venuos/logs/irq-read-loop-recheck \
  --sequence nop:23,csr:23,csr:52,nop:52
```

分散内联工具负责编译标记模板、派生两个 ELF/Image、检查唯一字节差异，并保存输入清单及完整构建命令。后续计时继续使用相同的 Linux 十二核运行器；本轮控制脚本保存在 `venuos/logs/linux-irq-read-20261128/inline_run.py`，其源码摘要也保存于结果中。复测时复制控制脚本，并将 `OUT` 改为新输出目录；已有计时目录会被拒绝复用。

```sh
python3 venuos/scripts/build-linux-irq-inline.py \
  --output venuos/logs/irq-read-inline-recheck --repeats 23
```

独立计数入口为 `profile-rv64-irq-reads.py --system linux|venuos --plugin PATH --output NEW_DIR`。插件以官方 QEMU 10.0.2 的头文件和 GLib 编译；校准使用 `calibration.S` 与已归档的裸机 QEMU 命令，要求读取、写入、读改写分别准确命中 10,000 次。计数命令不与性能计时并发执行。

## 5. 判断边界

本轮把频率差和单独读取的影响分开验证。次数差非常大，但相近规模的额外纯读取在 Linux 上没有制造同量级慢幅，后续应按完整路径继续定位。

### 5.1 纯读取假设

单条 `sstatus` 读取及其 QEMU TB 退出确有可观察成本；三组对照均不足以重现约 27% 的差距。因此当前将“纯读取指令本身”从主要原因候选中下调，而不是将 32 倍的次数差直接解释为主要耗时。实验也没有证明某类 trap 的逐次处理延迟。

### 5.2 剩余 guard 工作

Venuos 还执行了大量读改写，分配器和锁路径也包含 CPU-local 所有权检查、抢占记账、原子操作与同步边界。这些操作及共享锁保护范围没有在本次纯读取实验中被等价重建，整体成本仍需独立验证。分配器内嵌套的 heap gate/per-CPU slab guard，以及 MM 和 PI mutex 的相关调用链，比继续只统计 trap 总次数更适合作为后续观察单位。

本轮交付为 Linux 实现对照、独立指令计数和六次无插件完整编译的证据，不修改 Venuos 的 guard、分配器或 memcpy 实现。
