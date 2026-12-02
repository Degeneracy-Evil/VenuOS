# 文件映射首次读专项诊断

本轮接续计算与内存专项中的文件首次读信号，使用相同文件内容和明确预热条件，区分数据驻留、硬件缺页次数、页面对象准备和 PTE 发布的成本。程序与编排在 `experiments/file-read-probes/`；本轮不改变生产内核行为。已完成十二次无插桩运行和两次独立诊断，全部通过。证据指向逐页缺页与 MM 发布的累计开销，并确认只读邻页映射对稀疏访问存在工作放大；尚未把成本精确拆到某个内部函数，也未修改内核。

## 1. 诊断边界

`probe.c::variant` 只改变映射权限、共享方式、触页步长及页面对象的既有驻留条件，避免把完整编译中的其他操作带进实验。每个条件都使用相同 16 MiB 文件和相同可执行文件。

### 1.1 冻结输入

默认配对沿用上一轮 RV64 fork 候选和 LA64 当前生产配置、Linux 6.12.116、官方 QEMU 10.0.2，固定 12 vCPU／8 GiB。RV64 显式启用 Svvptc。每个 ISA 的两种系统执行完全相同的静态 musl 二进制，以 `-O2 -fno-tree-vectorize -fno-builtin-memcpy -static -std=c11 -Wall -Wextra -Werror` 编译。

`run.py::prepare` 从上一轮已恢复 ext4 日志、摘要未变的私有镜像复制，检查文件系统，再注入 `/venuos-file-read` 并读回核对。原盘和上一轮私有镜像都不写入。`run_one` 复用既有 CPU/MM 的 `config`、`capture`、官方 QEMU 包装器、冷盘检查和 parent-death 清理机制，Venuos 仍通过项目 `cargo xtask starry test qemu --fixed-elf` 入口执行。

### 1.2 计时条件

BusyBox taskset 在 exec 前绑定 guest CPU 0，程序入口再次核对。宿主 vCPU 使用 NUMA 1 的物理核 90、92 至 112，模拟器使用 114、116。正式计时串行执行，不与构建、另一台自有 VM 或路径采样重叠。

文件先写满 `0x5a`、fsync，并读回；每个映射条件前重新完整 pread。`cached` 在 mmap 之后、首次读之前以及首次读之后调用 mincore；这些观测均在计时外。mincore 表示 PTE 或文件后备数据的驻留快照，不能拿它的驻留数量当硬件缺页次数。文件由当前用户创建，满足 Linux 的文件驻留信息可见性条件。

## 2. 对照操作

`read_slots` 通过 volatile 64 位读取访问文件，每 4 KiB 取 8 字节，并校验完整求和。稀疏条件改为每 128 KiB 取一次。它们测量触页和地址翻译，不测连续文件读取带宽。

### 2.1 映射条件

每个条件分开记录 map、first、hot 和 unmap；first 是新映射的第一遍触页，hot 在同一映射上立即再读一遍。外部系统调用不在 first／hot 的循环内主动执行。

| 条件 | 改变的因素 | 预期辨识信号 |
| --- | --- | --- |
| `private_rw` | 私有 RW VMA，只执行读 | 复现上一轮的映射类型 |
| `private_ro` | 同一文件改为私有只读 | 检查可写 VMA 排除 fault-around 的影响 |
| `shared_ro` | 同一文件改为共享只读 | 区分 COW 后端与共享文件后端 |
| `private_rw_sparse` | RW，每 128 KiB 触页 | 减少需求缺页次数，保持映射大小 |
| `private_ro_sparse` | RO，每 128 KiB 触页 | 检查邻页映射对稀疏访问的额外工作 |
| `private_rw_alias` | 保留另一份已读完的同文件 RW 映射 | 检查共享 PageObject／provider 身份复用 |
| `private_rw_remap` | 释放 anchor 后再次建立 RW 映射 | 将对象驻留与文件缓存驻留分开 |

`pread_hot` 另外记录完整读回和末尾缓冲区核对的时间，工作量是 16 MiB 数据复制，与每页只读 8 字节的 first 不等价。所有条件读到的都是相同原文件字节，没有混入私有写时复制。

### 2.2 缺页统计

诊断内核只在当前 RV64 生产配置上增加已有 `venuos-fault-metrics`，通过 `build-riscv64-metrics.toml` 构建并单独冻结。`profile_start` 在预热、mmap 和 mincore 完成之后打开两秒窗口，窗口内执行选定条件的第一遍读；随后等待窗口过期、读取报告，再执行 hot。诊断程序与正式程序是同一二进制，通过参数选择模式。

`Timer` 统计 MM plan、prepare、apply、缓存发布与 local/remote TLB 阶段；`fault_handled` 包含其内部阶段，`cache_publish_*` 也可能包含在 apply 中，因此不能把所有行相加。诊断内核会增加锁和计时开销，诊断耗时不进入正式中位数，也不能直接当作未插桩内核的精确成本分账。

## 3. 源码解释

源码推断与实测结果分别记录；只有实测验证的部分才作为当前定位结论。这里关注首次读的成功路径，不扩大为整个 mmap、mincore 或文件系统 ABI 的兼容性审查。

### 3.1 可写映射

`AddrSpace::fault_around_window` 显式排除 `plan.vma_flags.contains(MappingFlags::WRITE)`。`CowBackend::prepare_fault_cached_pin` 和邻页批次也维持只读 VMA 条件。私有 RW VMA 即使触发读缺页，仍走普通单叶准备和发布；它可以借用缓存数据页，但不能使用当前只读邻页批量路径。

Linux 6.12.116 的 `do_fault` 按本次 `FAULT_FLAG_WRITE` 选择 `do_read_fault`，读路径可以进入 `do_fault_around`／`filemap_map_pages`。这与 Venuos 以整个 VMA 的 WRITE 权限排除邻页映射不同。固定源码与本机源文件摘要、片段保存在归档中的 `linux-source-evidence.json`；基准链接为 [Linux memory.c](https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/tree/mm/memory.c?h=v6.12.116)。

### 3.2 缓存页面对象

`CowBackend::prepare_read_cache_page_window` 在完整缓存页存在时取得 `CachedPagePin`，经 `FilePageDomain::reserve_page` 获取页面身份，再以 `FrameLease::borrowed` 复用缓存后备，不必复制完整数据页。它仍需建立页面对象、持有者及反向映射，并在 `with_current_page_backing` 下重验缓存 epoch 和后备身份，然后安装 PTE。缓存驻留只能排除“数据尚未在缓存”这一条件，不能消除这些 MM 工作。

保留 anchor 的 alias 条件用来检查已存在的页面对象是否减少准备成本；重新映射条件仍然重新建立 PTE。即使这些条件有差异，也不能只用总时间推导某一个锁或分配函数的精确占比。

## 4. 结果证据

每架构三个交错配对共十二次无插桩运行全部通过，共 348 条阶段测量；两个诊断运行另有 8 条测量。正式结果和路径统计不混算。原始输出、实际启动参数、文件摘要和预检记录均保留。

### 4.1 正式对照

全部 168 次 mincore 观测均显示完整驻留，包含首次读之前 84 次及之后 84 次；Linux LA64 每次为 1024 个 16 KiB 页，其余为 4096 个 4 KiB 页。这里控制的是文件后备驻留，不把不同架构的页数当作同一种硬件缺页数量。[统计摘要](results/file-read-probes-20261130/checks/summary.json) 保存三轮原值、范围、中位数与宿主时间边界。

| 条件与阶段 | RV Venuos / ms | RV Linux / ms | RV 比值 | LA Venuos / ms | LA Linux / ms | LA 比值 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 私有 RW 首次读 | 145.399 | 6.950 | 20.92 | 329.097 | 3.104 | 106.01 |
| 同一 RW 映射第二遍读 | 0.831 | 1.048 | 0.79 | 2.416 | 1.400 | 1.73 |
| 私有 RO 首次读 | 91.774 | 6.934 | 13.24 | 123.694 | 3.052 | 40.53 |
| 共享 RO 首次读 | 134.747 | 6.949 | 19.39 | 284.877 | 3.020 | 94.33 |
| 私有 RW 稀疏首次读 | 4.819 | 3.013 | 1.60 | 9.998 | 1.182 | 8.46 |
| 私有 RO 稀疏首次读 | 90.308 | 3.039 | 29.72 | 122.724 | 1.197 | 102.57 |
| 保留驻留 anchor 的 RW 首次读 | 138.386 | 5.546 | 24.95 | 311.397 | 2.812 | 110.73 |
| 释放 anchor 后 RW 重新映射首次读 | 144.564 | 7.055 | 20.49 | 318.581 | 3.033 | 105.05 |

私有 RW 触点减少 32 倍后，Venuos 总耗时约减少 30.2 倍／32.9 倍。按触点折算，RV64 连续触页约 35.5 微秒、稀疏约 37.6 微秒；LA64 分别约 80.3／78.1 微秒。这与逐页处理的累计成本一致，而不是一次覆盖整个 first 阶段的长停顿。额外驻留 anchor 只将 Venuos 首次读降低约 4.8%／5.4%，说明复用现有 PageObject 身份不足以消除主要成本，仍需为新 MM 位置建立槽位、映射与发布状态。

只将 VMA 改为只读后，RV64／LA64 正式首次读分别降低约 36.9%／62.4%，但仍比 Linux 高 13.24／40.53 倍。需求缺页减少并不等于逐页所有权和 PTE 发布工作消失。对于 128 KiB 间隔访问，只读条件仍接近顺序触页时间，分别比相同稀疏访问的 RW 条件慢约 18.7／12.3 倍；32 页邻页窗口把大量未访问页面也纳入了发布。该访问放大是优化约束，不能据此建议直接为所有 RW VMA 启用相同窗口。

第二遍短循环存在布局／翻译状态波动，例如 RV64 Linux 部分 hot 样本约 0.025 毫秒、另一些约 1 毫秒；全部原值保留，没有选择性丢弃。它们相对首次读仍很小，但不能拿 hot 的单轮高倍数解释整编差额。当前实验也没有记录 QEMU 软件 TLB 大小变化或具体地址布局，因此不对这些短时波动另作机制结论。

### 4.2 路径分布

两个 RV64 窗口均完整覆盖首次读，未发生 retry 或失败。RW 窗口中目标读的未映射文件页准备为 4096 次，RO 为 129 次；32 页窗口与 VMA 边界不必对齐，所以不是强行要求恰好 128。两窗口还各有 4 次已有文件映射的准备，计入总体 handled，但没有将它们归因于目标文件首次读。

| 诊断阶段 | RW 次数 | RW 总毫秒 | RO 次数 | RO 总毫秒 |
| --- | ---: | ---: | ---: | ---: |
| 文件未映射页准备 | 4096 | 61.455 | 129 | 3.905 |
| 总 handled | 4100 | 176.584 | 133 | 94.985 |
| MM plan 等待 | 4100 | 1.832 | 133 | 0.131 |
| MM plan 持有 | 4100 | 11.743 | 133 | 1.273 |
| MM apply 等待 | 4100 | 1.862 | 262 | 0.222 |
| MM apply 持有 | 4100 | 87.026 | 262 | 30.813 |
| 缓存发布等待 | 4096 | 0.848 | 258 | 0.097 |
| 缓存发布持有 | 4096 | 11.456 | 258 | 2.682 |
| local TLB 阶段 | 4100 | 0.675 | 133 | 0.101 |
| remote TLB 阶段 | 0 | 0.000 | 0 | 0.000 |

诊断首次读总时间分别为 193.987 和 95.691 毫秒。这些不是正式中位数。RW 的 MM apply 与准备阶段明显大于 local TLB 阶段，且没有进入 remote TLB 阶段；因此当前已预热、单 hart 新 MM 的 RW 普通单叶路径不是以直接 TLB 维护耗时为主。该 local TLB 指标包括函数和观测开销，不能当成 SFENCE 指令独占时间。

RO 将需求缺页减少约 32 倍，但仍需发布整个 16 MiB 的页面。`prepare_read_batch` 中邻页的准备没有纳入每个需求叶子的 `prepare_file_missing` 计时，不能用 61.455 降至 3.905 毫秒宣称全部准备成本消失。`fault_handled` 外层仍包含邻页准备、槽位建立和批次收尾。RO 的 `finish_read_batch` 还逐邻页调用 `update_mmu_cache_new_mapping`，这些调用没有逐个包在 `local_tlb` 计时中，所以 RO 的 0.101 毫秒不是全部本地更新耗时。当前统计定位的是 RW 单叶路径的主要阶段；邻页批次和剩余成本尚不能精确拆到单个分配器、BTreeMap 或锁函数。

### 4.3 全部阶段

map、首次读、第二遍读和 unmap 分开报告，便于检查工作是否迁移到其他阶段。每项 `bytes` 表示该映射跨度；first／hot 的实际读取为每触点 8 字节，不能把 16 MiB 一律作为有效传输字节换算带宽。

| 操作 | RV Venuos / ms | RV Linux / ms | RV 比值 | LA Venuos / ms | LA Linux / ms | LA 比值 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `pread_hot` | 19.899 | 22.100 | 0.90 | 19.231 | 6.739 | 2.85 |
| `private_rw_map` | 0.242 | 0.090 | 2.70 | 0.227 | 0.081 | 2.81 |
| `private_rw_first` | 145.399 | 6.950 | 20.92 | 329.097 | 3.104 | 106.01 |
| `private_rw_hot` | 0.831 | 1.048 | 0.79 | 2.416 | 1.400 | 1.73 |
| `private_rw_unmap` | 31.589 | 4.279 | 7.38 | 27.732 | 0.520 | 53.32 |
| `private_ro_map` | 0.134 | 0.066 | 2.02 | 0.166 | 0.059 | 2.82 |
| `private_ro_first` | 91.774 | 6.934 | 13.24 | 123.694 | 3.052 | 40.53 |
| `private_ro_hot` | 0.798 | 0.999 | 0.80 | 1.778 | 1.344 | 1.32 |
| `private_ro_unmap` | 29.983 | 4.221 | 7.10 | 26.859 | 0.407 | 66.07 |
| `shared_ro_map` | 1.120 | 0.170 | 6.59 | 0.762 | 0.152 | 5.02 |
| `shared_ro_first` | 134.747 | 6.949 | 19.39 | 284.877 | 3.020 | 94.33 |
| `shared_ro_hot` | 0.861 | 1.033 | 0.83 | 2.330 | 1.338 | 1.74 |
| `shared_ro_unmap` | 36.557 | 4.259 | 8.58 | 34.590 | 0.421 | 82.19 |
| `private_rw_sparse_map` | 0.129 | 0.074 | 1.75 | 0.162 | 0.058 | 2.82 |
| `private_rw_sparse_first` | 4.819 | 3.013 | 1.60 | 9.998 | 1.182 | 8.46 |
| `private_rw_sparse_hot` | 0.036 | 0.037 | 0.99 | 0.122 | 0.195 | 0.62 |
| `private_rw_sparse_unmap` | 1.506 | 2.207 | 0.68 | 1.460 | 0.251 | 5.81 |
| `private_ro_sparse_map` | 0.127 | 0.063 | 2.00 | 0.152 | 0.055 | 2.79 |
| `private_ro_sparse_first` | 90.308 | 3.039 | 29.72 | 122.724 | 1.197 | 102.57 |
| `private_ro_sparse_hot` | 0.036 | 0.037 | 0.98 | 0.132 | 0.190 | 0.70 |
| `private_ro_sparse_unmap` | 29.890 | 2.200 | 13.59 | 26.976 | 0.257 | 104.80 |
| `private_rw_alias_map` | 0.111 | 0.090 | 1.24 | 0.167 | 0.096 | 1.74 |
| `private_rw_alias_first` | 138.386 | 5.546 | 24.95 | 311.397 | 2.812 | 110.73 |
| `private_rw_alias_hot` | 0.804 | 1.010 | 0.80 | 2.337 | 1.326 | 1.76 |
| `private_rw_alias_unmap` | 18.602 | 2.857 | 6.51 | 18.340 | 0.272 | 67.45 |
| `private_rw_remap_map` | 0.125 | 0.069 | 1.80 | 0.182 | 0.058 | 3.15 |
| `private_rw_remap_first` | 144.564 | 7.055 | 20.49 | 318.581 | 3.033 | 105.05 |
| `private_rw_remap_hot` | 0.819 | 1.003 | 0.82 | 2.338 | 1.329 | 1.76 |
| `private_rw_remap_unmap` | 29.871 | 4.276 | 6.99 | 26.890 | 0.461 | 58.39 |

RV64／LA64 的生产配置和 Linux base page 大小仍不同，这些倍数用于同架构定位。两架构均存在显著文件首次读开销；私有 RW 首次读的 Venuos/Linux 比值为 RV64 20.92、LA64 106.01，其比值之比约 0.197，方向与待解释的 RV64 整编额外差距相反。因此本发现记录为共享缺页事务的成本，不再作为跨架构排查主线。`prepare_read_batch`、`prepare_slot_publication`、`apply_slot_publication` 与普通缺页回滚快照的优化另行评估；跨架构主线改为同地址空间／跨进程切换和映射操作之后的热访问恢复成本，仍以同架构 Linux 为参照。

后续[跨架构热访问实验](TRANSLATION-RECOVERY-20261130.md) 已观察到 LA64 Linux 的 STLB 配置受到当前 QEMU 写入实现影响，并通过计时前寄存器对照验证其性能后果。该参照因素与本轮共享缺页事务成本分别记录，不能仅由 LA64 整编成绩接近 Linux 推断共同路径没有额外开销。

参照修正后的[文件缺页发布调查](FAULT-PUBLICATION-20261130.md) 继续拆分页面准备、回滚前像、PTE 安装、rmap 和 provider 发布，并使用修复版 QEMU 单独比较局部候选；本报告的冻结输入与原始成绩保持不变。

## 5. 复现与兼容范围

复现依赖冻结内核、固件、官方及私有镜像和交叉编译器；仓库归档只保存小型证据，移机需按 manifest 恢复大文件。专项程序的成功不能证明整个 Linux ABI 完整兼容。

### 5.1 执行入口

原生对照和诊断采用不同冻结内核；诊断产物必须先冻结，正式测量期间不进行诊断构建。`run.py` 对已有准备和运行目录拒绝覆盖。

```bash
. venuos/env.sh
python3 venuos/experiments/file-read-probes/run.py --output venuos/logs/file-read-probes-20261130 prepare
cargo xtask starry build --arch riscv64 -c venuos/experiments/file-read-probes/build-riscv64-metrics.toml
python3 venuos/logs/file-read-probes-20261130/freeze-profile.py
python3 venuos/experiments/file-read-probes/run.py --output venuos/logs/file-read-probes-20261130 run --arch rv64 --system venuos --profile private_rw
python3 venuos/experiments/file-read-probes/run.py --output venuos/logs/file-read-probes-20261130 run --arch rv64 --system venuos --profile private_ro
python3 venuos/experiments/file-read-probes/run.py --output venuos/logs/file-read-probes-20261130 matrix
python3 venuos/experiments/file-read-probes/analyze.py --output venuos/logs/file-read-probes-20261130
```

脚本中冻结输入来自上一轮已核对的本机目录，输入摘要由 `prepared.json` 固定。首次准备不是从未经检查的原盘直接写文件，因此不会复用上一轮已排除的 journal 重放错误。

一次诊断预检在模拟器 exec 之前被路径审计拒绝：xtask 将符号链接还原为原镜像路径，与单独诊断 manifest 的目录不一致。之后使用相同受 snapshot 保护文件的硬链接，未修改镜像字节。失败原样保留，不作为测量样本。另一次冻结准备在 ELF/BIN 转换后、符号生成退出前开始；在启动任何 VM 前已从成功退出的构建重新复制 ELF/BIN/AXBT/AXKS 并重打包、核对归档，manifest 保留该预检说明。

### 5.2 系统调用边界

本轮不改变系统调用实现，定位对象是 mmap 文件首次读，以及用于解释它的 mincore 驻留查询。fd 创建、预热、同步和资源清理只是测量准备，不扩大为这些辅助系统调用的兼容性审查。以下记录成功路径的 Linux 基准、StarryOS 状态所有者与证据；未覆盖的错误优先级、写保护／COW、竞争截断及回收使完整实现结论仍为无法确认。

| 系统调用/编号 | Linux 基准与稳定链接 | Linux 可观察语义 | StarryOS 入口与调用链 | 实现结论 | 测试与证据 |
| --- | --- | --- | --- | --- | --- |
| mmap/222，RV64、LA64；私有 RW 文件读 | [v6.12.116 memory.c](https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/tree/mm/memory.c?h=v6.12.116) | 读原文件内容，私有写走 COW；读缺页可尝试 map_pages | sys_mmap → new_cow → 进程 MmPin → prepare_read_cache_page → 共享 FilePageDomain → apply_prepared_page_fault；可写 VMA 不走邻页批次 | 无法确认 | 每架构三对首次／再次读取与校验通过；本轮没有直接写保护、COW、失败及竞争回归 |
| mmap/222，RV64、LA64；私有 RO 文件读 | [v6.12.116 memory.c](https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/tree/mm/memory.c?h=v6.12.116) | 读原文件，拒绝写入；可尝试邻页映射 | sys_mmap → new_cow → MmPin → fault_around_window → prepare_read_batch／apply_read_batch；进程 MM 持有页面槽位，共享 FilePageDomain 保持后备身份 | 无法确认 | 每架构三对读取及稀疏条件通过；RV64 129 次未映射文件页准备；未执行拒写和竞争回归 |
| mmap/222，RV64、LA64；共享 RO 文件读 | [v6.12.116 filemap.c](https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/tree/mm/filemap.c?h=v6.12.116) | 读共享文件内容，映射不可写 | sys_mmap → new_file → FileBackend::prepare_fault → FilePageDomain → apply_prepared_page_fault；该后端不返回私有 COW 邻页 pin 批次 | 无法确认 | 每架构三对读取校验通过；未测试其他写者的可见性、拒写及并发截断 |
| mincore/232，RV64、LA64 | [v6.12.116 mincore.c](https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/tree/mm/mincore.c?h=v6.12.116) | 返回 PTE／可见文件缓存驻留快照，不保证后续持续驻留 | sys_mincore → 进程 MM mincore_probe → MappingOperation::mincore_resident → 共享缓存查询 → vm_write_slice | 无法确认 | 168 次正式观测全驻留；未执行不可见凭据、错误优先级和回收竞争回归 |

表中的无法确认指完整 ABI 行为没有在本轮得到证明，不代表已发现内容错误。所有已执行条件的返回值和数据校验均通过；本轮没有内核修复，也没有宣称完成新的兼容性支持。

### 5.3 证据校验

`analyze.py` 核对十二次正式运行的实际 QEMU／内核字节、Svvptc、12 核／8 GiB、绑核、工作量、校验值与退出状态，并将两份两秒诊断窗口单列。`evidence.py` 在所有 VM 退出后验证程序、官方原盘、父实验私有盘和本轮私有盘摘要，再归档小型证据；大镜像、固件和二进制不放入仓库。

最终审计与无损日志索引见 [审计结果](results/file-read-probes-20261130/checks/final-audit.json) 和 [日志压缩索引](results/file-read-probes-20261130/compression-index.json)。两架构 C 的 Werror 构建与静态 ELF 检查、Python 语法、175 份归档文件摘要、32 份日志解压摘要、文档链接和接缝检查均已通过。宿主开始／结果边界与首次读 guest 计时的最大绝对差约 22.7 毫秒，包含串口和记录边界；较短 case 不以宿主跨度代替 guest 指标。正式三轮原值均保留，阶段比值不能直接换算为 BuildStorm 收益。
