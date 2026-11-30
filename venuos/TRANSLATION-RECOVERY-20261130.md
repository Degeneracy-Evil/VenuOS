# 跨架构性能差异与 LA64 翻译缓存参照

本轮转回“为什么 Venuos 在 RV64 相对 Linux 更吃亏”的主线，发现了一个影响此前推断的具体因素：当前官方 QEMU 10.0.2 的 STLBPS 写入 helper 忽略新值。Linux LA64 使用 16 KiB 页，运行时 STLBPS 却停在 12，普通页只能使用 64 项 MTLB；Venuos 的 4 KiB 页可以使用 2048 项 STLB。三组独立诊断只在计时前修正 CPU 0 的这个值，大跨距纯读取中位数从 189.22 ms 降至 31.51 ms。它证明 LA64 参照存在模型因素，尚未定量解释完整 BuildStorm 的全部差额。

## 1. 跨架构判断

本轮采用四方对照，以同架构 Linux 消除一部分 ISA 与模拟器的固有速度差异，再检查 Venuos 的相对落后是否在 RV64 更突出。只发现一个共同慢操作，不足以满足这个判断。

### 1.1 差异方向

对同一条件定义 `R = (Venuos_RV / Linux_RV) / (Venuos_LA / Linux_LA)`。R 大于 1 才表示 Venuos 相对 Linux 的额外耗时在 RV64 更突出；小于 1 的共同慢路径不能单独解释该方向，除非还有操作频率或工作量的证据。

上轮文件私有 RW 首次读的 Venuos/Linux 比值为 RV64 20.92、LA64 106.01，R 约 0.197。它值得记录为共享缺页事务成本，但方向与待解释的整编差异相反，因此不再作为跨架构调查的首要优化目标。相同 Rust 源码仍可能因后端、配置、生成代码和工作量而有不同成本；不能仅凭“共享代码”排除，也不能仅凭高倍数选为根因。

### 1.2 历史参照

[既有完整编译对照](BUILDSTORM-LINUX-20261127.md) 中，LA64 的 Venuos/Linux 为 0.988，RV64 为 1.270，两架构分别使用官方 12 核和 8 核。后续 Svvptc 与 fork 候选采用 RV64 12 核，仍有约 16%–18% 的历史 Linux 差额，详见 [fork 实验](FORK-PTE-FLUSH-20261129.md)。这些不是同轮、同核数的一份可加和成本预算。

LA64 在官方模型上的接近成绩是真实观测，但不能由此直接推断其共享内核机制都接近 Linux：某一部分优势可能抵消另一部分额外成本。本轮专门寻找这种架构与参照条件之间的交互，不重新运行完整编译。

## 2. 对照负载

`experiments/translation-recovery/probe.c` 将相同热用户内存读取与系统调用、权限切换、映射事务、同 MM 线程切换和跨 MM 进程切换交叉组合。它在每个 ISA 只编译一次静态 musl 程序，两种 OS 执行相同字节。

### 2.1 操作与工作集

每个条件固定执行 1000 轮，前置 64 轮预热。计时只包围整个循环，不在每轮操作和随后的读取之间插入时钟读取。用户数据按触点编号初始化，每个条件核对精确求和；保护区域与读取区域分离。

| 操作 | 每轮行为 | 辨识目标 |
| --- | --- | --- |
| `none` | 空操作，再读取工作集 | 纯用户态热读取 |
| `getpid` | 一次原始系统调用，再读取 | 普通陷入之后的影响 |
| `protect` | 不相关区域 R/RW 两次修改，再读取 | 有效 PTE 权限变化之后的影响 |
| `noop` | 同区域两次重复设置 RW，再读取 | 不改变权限的控制 |
| `mapnone` | 64 KiB PROT_NONE map/unmap，再读取 | 地址空间事务之后的影响 |
| `thread` | 同 MM 线程一次管道往返，再读取 | 相同地址空间中的调度 |
| `process` | 不同 MM 子进程一次相同管道往返，再读取 | 地址空间切换 |

工作集为 0、16、64、256 个触点，跨度 16 KiB；另有 64 触点、4 KiB 跨距控制，共 35 个条件。每触点只读取 8 字节，`bytes` 是映射跨度，不能作为实际传输量换算带宽。0 触点用于观察操作本身，其空循环非常短，不将其倍率作为主要结论。

进程 peer 在 pthread 创建之前 fork；所有 peer 都继承 guest CPU 0 亲和性，按 ready/请求/应答协议同步，不使用延时猜测切换完成。工作区域在 fork 之后才由父进程建立，子进程不拥有其 PTE。两个 peer 在相应条件之外阻塞，并在所有测量后退出、join/wait。线程与进程使用相同的一字节管道往返，不把切换总时间称为纯硬件安装成本。

### 2.2 固定条件

`run.py` 复用现有 CPU/MM 的 `config`、`capture`、冷盘验证、官方 QEMU 包装器和父进程退出清理。Venuos 经 `cargo xtask starry test qemu --fixed-elf` 运行，准备构建在 VM 之前完成。两系统各使用相同的官方 QEMU 10.0.2、12 vCPU、8 GiB；RV64 显式 `svvptc=on`，Venuos RV64 为 fork 候选，LA64 为上一轮冻结的当前生产内核。Linux 均为 6.12.116。

程序在 exec 前后核对 CPU 0，并在建立工作区域前调用进程级 PR_SET_THP_DISABLE。实际 LA64 页表观测另外确认 Venuos 普通叶为 4 KiB，Linux 为 16 KiB，未将该设置的返回值单独当作叶大小证明。宿主 vCPU 固定于 NUMA 1 的 90、92 至 112，emulator 为 114/116，保留 SMT 兄弟；不强制内存 NUMA 绑定。正常计时、构建和调试串行分离。

## 3. 无插桩结果

先完成一轮四方筛选，发现符合跨架构方向的用户态大跨距信号后，再完成两轮配对，没有根据耗时丢弃样本。十二次正常运行的 420 个条件全部通过，三轮原值、范围和工作量保存在 [统计摘要](results/translation-recovery-20261130/checks/summary.json)，完整 35 项见 [结果表](results/translation-recovery-20261130/checks/table.md)。

### 3.1 直接操作

无工作集时，getpid 的 Venuos/Linux 比值为 RV64 1.746、LA64 1.774；线程管道往返为 1.699／2.805，进程往返为 1.741／3.044。它们未支持“这些操作的相对退化在 RV64 特别严重”。带工作集的进程条件也没有给出这一方向，不能继续将任意共同调度成本列为 RV64 独有解释。

默认 mprotect 优化配置在两架构并不相同，尤其 LA64 没有 RV64 的 unchanged 快捷路径；该控制保留原始数据，不用于声称纯 ISA 差异。操作与读取组合也不是天然可加和的：MM 大小、缓存状态和调度均可能影响总时间，不能直接相减就称为精确 TLB 恢复成本。

### 3.2 用户态读取信号

以下三轮中位数只包含 `none` 条件，没有主动的逐轮系统调用。预热与初始化在计时之外，实际循环和结果在同 ISA 的两种 OS 上一致。

| 工作集 | RV Venuos/ms | RV Linux/ms | RV V/L | LA Venuos/ms | LA Linux/ms | LA V/L | R |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 64 触点，4 KiB 跨距 | 0.180 | 0.279 | 0.646 | 0.142 | 0.211 | 0.673 | 0.959 |
| 64 触点，16 KiB 跨距 | 14.172 | 17.857 | 0.794 | 6.523 | 9.476 | 0.688 | 1.153 |
| 256 触点，16 KiB 跨距 | 55.151 | 69.422 | 0.794 | 26.909 | 187.668 | 0.143 | 5.541 |

最突出的方向差异来自 LA64 Linux 的大工作集劣势，而不是 RV64 Venuos 在相同循环中比 Linux 更慢。紧凑控制的 R 接近 1；非常短的 16 触点条件仍有额外波动和计时边界成本，其全部结果保留，不将小绝对差额作为整编解释。

## 4. 模拟器运行状态

两次独立只读观察使用相同冻结内核、官方 QEMU 和程序，在相同大工作集的用户指令位置暂停，再读取 guest 和 QEMU 的原始 CPU 状态。带停顿的两次运行仅验证内容与状态，不参与第 3 节计时。

### 4.1 实际页与两层缓存

用户 ELF 是固定 ET_EXEC；根据冻结二进制反汇编在 `group` 入口选择 256 触点，再停于实际循环 PC `0x120000cfc`。寄存器确认模式 0、跨距 16384 和首次循环，并逐字节核对运行时指令与相同 ELF。随后对同一官方 QEMU 进程作宿主 GDB 只读检查，以 DWARF 中的 CPU0 结构核对 PC、CSR、软件 TLB 和 2112 项架构 TLB。GDB 的扩展 XML 警告原样保留；核心 PC 与寄存器另由模拟器原始状态交叉核对。

| 状态 | Venuos LA64 | Linux LA64 |
| --- | ---: | ---: |
| 实际普通页表叶大小 | 4 KiB | 16 KiB |
| CSR_STLBPS | 12 | **12** |
| 目标的架构 TLB 页大小 | 12 | 14 |
| 有效架构条目分布 | 477 项 PS=12 | 64 项 PS=14 |
| 当前工作集架构覆盖触点 | 252/256 | 114/256 |

源自 [观察记录](results/translation-recovery-20261130/checks/observe/la64-linux-1/host-snapshot.json) 的 Linux PS=14 条目全部位于 MTLB 索引，Venuos 则使用 STLB。两系统该时刻用户软件 TLB 都只有 64 项；256 个 16 KiB 跨距地址只落在 16 个直接索引上，索引冲突会放大下一层翻译差异。快照不是 miss 次数测量，252/114 也是一个时刻的状态，不能当成长期命中率。

页表遍历由实际 PGDL、PWCL/PWCH 和物理条目确定，原始值保存在 `page-walk.json`。Linux PTBASE 为 14，Venuos 为 12，排除了仅靠 libc 页大小报告造成的误判，也没有看到工作集被匿名大页覆盖。

### 4.2 写入丢失的证据

冻结 Linux 的 `tlb_init` 反汇编实际包含 `li.w $t0,14; csrwr $t0,0x1e`，与 [Linux v6.12.116 初始化源码](https://github.com/gregkh/linux/blob/v6.12.116/arch/loongarch/mm/tlb.c) 一致。不能因为源码写入正确，就假定运行值已经正确。

当前 QEMU 二进制的 `helper_csrwr_stlbps` 只读取旧值、检查旧页大小并返回，没有保存传入的 val。[QEMU v10.0.2 同名源码](https://github.com/qemu/qemu/blob/v10.0.2/target/loongarch/tcg/csr_helper.c) 也有这一行为。源码摘录与摘要见 [机制来源](results/translation-recovery-20261130/checks/mechanism-sources.json)，实际冻结文件的反汇编见 [QEMU helper](results/translation-recovery-20261130/checks/qemu-stlb-write.log.gz) 和 [Linux 初始化](results/translation-recovery-20261130/checks/linux-tlb-init.log.gz)。结论限定于当前已核对版本与二进制。

`helper_tlbfill` 只有在条目页大小等于 CSR_STLBPS 时才选择 2048 项 STLB，否则选择 64 项 MTLB。QEMU 复位选择受支持的最小页大小 12；Linux 的 14 写入被丢弃，因此其普通页落入 MTLB。Venuos 的 12 与复位值相同，没有遭到同样的容量限制。相同 QEMU 二进制不保证不同页配置的 OS 得到相同的性能待遇。

## 5. 寄存器因果对照

本节只测试上述机制，不修改 Venuos、Linux 或 QEMU 文件。六次 Linux LA64 诊断在相同官方二进制内，对 CPU0 CSR_STLBPS 分别赋值 12、14，三个配对交错顺序运行；程序和读写校验完全相同。

### 5.1 干预边界

所有 peer 仍固定于 CPU0。首次在第一个工作集函数入口暂停，此时尚未进入任何 case 的计时；宿主 GDB 只写 CPU0 的 CSR_STLBPS，并核验写前 STLB 没有有效条目，避免重新解释存量 STLB。原 MTLB 的条目保留独立页大小，不更改 PTE、权限、ASID 或失效代码。

第二个观察点在 256 触点预热之后、读取起始时钟之前；验证新值仍然生效和工作集已经进入 STLB，随后 detach。没有 GDB 停顿落在任何条件的计时段内。这些仍是独立机制诊断，不替换原生结果或官方模型成绩。

### 5.2 三轮结果

对照读取均在正常 guest 指令中执行，只有计时前的寄存器值不同。完整逐轮值和状态见 [处理摘要](results/translation-recovery-20261130/checks/treatment-summary.json)。

| 条件 | STLBPS=12 中位数/ms | STLBPS=14 中位数/ms | 14/12 |
| --- | ---: | ---: | ---: |
| 256 触点纯读取 | 189.222 | **31.511** | **0.167** |
| 256 触点＋线程往返 | 225.508 | 44.515 | 0.197 |
| 256 触点＋进程往返 | 268.614 | 79.055 | 0.294 |
| 64 触点、4 KiB 跨距纯读取 | 0.214 | 0.211 | 0.984 |

纯读取控制三轮为 190.562、189.222、188.227 ms；修正三轮为 34.595、29.959、31.511 ms，范围不重叠，中位数少约 83.35%。紧凑控制没有同量级变化，且仍保留修正条件下 0.308 ms 的较慢样本。修正后的快照全部覆盖 256 个目标触点，目标 PS=14 条目位于 STLB；控制则仍在 MTLB。这使因果证据超出了单纯的时间相关性。

本轮没有重测完整编译，不把该项六倍变化外推为整个 Linux LA64 编译的收益，也没有把原生 Venuos 数值与诊断 Linux 数值合成新的正式跨系统成绩。

## 6. 排查主线与复现

当前新增结论是 LA64 参照受到具体模拟器实现影响。它能解释为何“Venuos 在 LA64 看起来接近 Linux”不能直接作为“共享流程已接近 Linux、额外问题必在 RV64 后端”的证明；RV64 相对 Linux 的既有差距仍需继续调查。

### 6.1 后续判断边界

共享事务成本单独记录，停止按任意高倍数继续选择 RV64 优化目标。架构效率诊断需要同时区分官方模型成绩、控制了 STLB 配置的机制实验，以及页粒度匹配的 Linux 参考。当前相同程序已经表明，LA64 的用户读取优势可以掩盖一部分更高的共同操作成本，但尚未测出它在整编中的权重。

本轮没有找到一条可直接归因全部 RV64 整编余量的内核调用链，没有修复原 rustc SIGBUS，也未作这种声明。后续若要定量闭合整编差额，需在明确分离模型因素的 LA64 参照下测量实际负载权重；不能把本专项的操作时间直接相加为完整编译预算。

### 6.2 验证入口

正常对照使用项目环境和冻结输入，准备、首轮筛选和后两轮分别保存状态，已有目录拒绝覆盖。Linux 经既有直接启动运行器，Venuos 经项目外部固定 ELF 测试入口。

```bash
. venuos/env.sh
python3 venuos/experiments/translation-recovery/run.py --output venuos/logs/translation-recovery-20261130 prepare
python3 venuos/experiments/translation-recovery/run.py --output venuos/logs/translation-recovery-20261130 matrix --samples 1
python3 venuos/experiments/translation-recovery/run.py --output venuos/logs/translation-recovery-20261130 matrix --start 2 --samples 2
python3 venuos/experiments/translation-recovery/analyze.py --output venuos/logs/translation-recovery-20261130
```

独立观察与寄存器对照的实际驱动分别为归档中的 `checks/observe/run.py`、`checks/observe/treat.py`；它们依赖冻结用户 ELF、相同 QEMU DWARF 和本机隔离 GDB 工具目录，移机需恢复大输入并核对摘要。原生源文件和全部诊断驱动的摘要由 `driver-sources.json` 固定。

两架构 C 以 Werror 构建通过；十二次正常运行及八次独立诊断共 700 条内容／条件判定通过，其中只有 420 条进入原生统计。实际 QEMU、内核、固件、绑定、退出状态、原盘、父实验私有盘和本轮私有盘均由 [最终审计](results/translation-recovery-20261130/checks/final-audit.json) 核对；大镜像、固件和可执行文件不放入仓库。日志无损 gzip，解压摘要在 `compression-index.json`。本轮没有 Rust 或生产内核改动。

归档共 303 个文件，302 项 SHA-256、69 份日志解压摘要、14 个 Python 源文件的语法与实验源文件归档一致性检查通过；文档链接、差异空白与 `venuos/scripts/check-seams.sh` 检查通过。未运行无关的 Rust 构建或 Clippy 矩阵。

后续[完整 BuildStorm 修复对照](BUILDSTORM-STLB-20261130.md) 已完成三轮串行矩阵：LA64 Linux 中位数由 596.61 降至 464.13 秒，Venuos 为 582.00／567.28 秒；修复后 Venuos 相对 Linux 慢 22.22%，同期 RV64 十二核慢 17.84%。这补齐了完整负载的权重证据；具体成对重编译条件、原始样本和解释边界以该报告为准，本报告中的原生专项结果不变。
