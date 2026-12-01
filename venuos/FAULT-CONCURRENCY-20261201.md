# 同一地址空间的缺页并发

在 `b7a6e3e`，StarryOS 已经能在地址空间（MM）锁外准备缺页所需的物理页和页表节点。两个线程访问不同页时，先提交的一方仍会让另一方丢弃准备结果。建议先让无关提交后的计划可以继续使用，再拆分 VMA 根发布与页表安装的同步边界。私有可写文件映射上的首次读另有减少缺页次数的空间，可以独立验证。

## 1. 固定工作量下的并发代价

本次在 RV64 比较 Venuos 与 Linux 6.12.116。两边使用相同的静态程序、ext4 测试数据和 STLBPS 修复版 QEMU，配置为 12 vCPU、8 GiB。每轮先用 `pread` 预热 16 MiB 文件，再建立新的可读写私有映射。工作线程分别绑核，各读互不重叠的一段，共触及 4096 个 4 KiB 页。两个系统各启动一次，每个线程数测三次，24 次内容校验均通过。

| 同一 MM 的线程数 | Venuos 首次读中位数（ms） | Linux 首次读中位数（ms） | Venuos 的 pgfault 增量中位数 | Linux 的 pgfault 增量中位数 |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 141.467 | 7.201 | 4096 | 259 |
| 2 | 197.836 | 3.720 | 7258 | 259 |
| 4 | 2112.005 | 1.959 | 11931 | 259 |
| 8 | 3698.736 | 1.037 | 18609 | 259 |

同样的 4096 次读，从一个线程增加到八个线程，Venuos 用时增至 26.1 倍，Linux 获得约 6.9 倍加速。时间从主线程放行计到最后一个工作线程完成读取；`/proc/vmstat` 的 `pgfault` 是全系统计数，采样窗口还包含线程收尾。它能反映缺页放大，区分 epoch 重试、页表路径冲突和锁等待则需要单独计数。本机实验归档为 `venuos/logs/fault-scale-kIzQZ7/`，其中 `summary.json` 保留逐轮数据和二进制摘要。该目录由 Git 忽略。本轮覆盖 RV64 热文件首次读，LA64 和 BuildStorm 的端到端收益仍待测量。

## 2. 缺页路径的同步边界

基线 `b7a6e3e` 的 `MmPin` 在 MM mutex 内执行 plan，释放锁后准备文件页、物理帧和页表 deposit，再取得同一把锁执行 apply。普通缺页的候选取消和远程 TLB 服务已经能在锁外完成。第 4 节记录准备结果的复用，第 5 节记录随后移到锁外的 VMA 查找。[缺页入口与完成路径](../os/StarryOS/kernel/src/mm/aspace/lifecycle.rs)

### 2.1 已提交的 VMA 根

`AddrSpace::vma_root` 持有 path-copy AVL 的不可变根，旧快照可以跨锁存活。普通 fault 仍须在 MM mutex 内取得根并检查 VMA、swap 状态和 PTE。`MmInner::root` 发布的是调度器安装用的硬件页表根地址。两种根的生命周期和用途不同。部分 writer 会先替换 `vma_root`，提交失败时再恢复旧值；当前 mutex 遮住了这段临时状态。独立读入口只能向读者发布已提交的根。[地址空间与计划](../os/StarryOS/kernel/src/mm/aspace/mod.rs) · [advice 的提交与恢复](../os/StarryOS/kernel/src/mm/aspace/advice.rs)

### 2.2 异页计划相互失效

`page_fault_plan_is_current()` 先比较整个 MM 的 epoch，再重验目标 PTE 和 VMA。下面的交错只需要两个空叶项，即使两页属于不同 VMA 也会发生。[计划校验与安装](../os/StarryOS/kernel/src/mm/aspace/mod.rs)

```mermaid
sequenceDiagram
    participant A as 线程 A（页 P）
    participant M as 同一 MM
    participant B as 线程 B（页 Q）
    A->>M: 取得 epoch e 下的 P 计划
    B->>M: 取得 epoch e 下的 Q 计划
    Note over A,B: 各自在锁外完成 prepare
    A->>M: 安装 P，提交到 e+1
    B->>M: 尝试安装 Q
    M-->>B: epoch 已变，取消并返回 Retry
```

B 此时尚未比较 Q 的 PTE。用户态 fault 返回后重试原指令，可能再次经历陷入、取页和取消。全局 epoch 同时供 receipt、TLB 确认和退休使用；需要缩小的是“什么变化会使这份计划失效”的判定范围。[用户态重试入口](../os/StarryOS/kernel/src/task/user.rs) · [MutationGate](../os/StarryOS/kernel/src/mm/aspace/mutation.rs)

### 2.3 页表安装与失败恢复

`apply_prepared_page_fault()` 持有整个 MM mutex。对 `Installed`，已有末级页表中的空叶项也会先取 `lock_structure()`，再取 PTE stripe。只读邻页批次也在 MM mutex 内执行 apply。底层 `try_map_page_with()` 接受独占的页表引用，`Frame::as_slice_mut()` 可以构造覆盖整张页表页的可变切片。两个虚拟地址落在不同 stripe，仍可能修改同一张末级表；放开外锁前必须解决页表页的存活和 Rust 引用的独占范围。[条带锁](../os/StarryOS/kernel/src/mm/aspace/domain.rs) · [deposit 安装](../memory/page-table-generic/src/table.rs) · [页表页访问](../memory/page-table-generic/src/frame.rs)

单页路径在 PTE 安装后才调用 `publish_prepared_fault_owner()` 准备并发布 slot、rmap 与 provider 状态。`restore_mapping_preimage_ranges()` 在恢复目标范围后还会写回整棵 VMA 根和整份 `vm_stat`。若直接允许并行 apply，一个失败事务就可能覆盖另一事务已经提交的状态。邻页批次已经能预备 slot 并按已安装的叶项回退，可作为拆分单页路径的起点。[所有者发布与前像恢复](../os/StarryOS/kernel/src/mm/aspace/mod.rs) · [批次准备](../os/StarryOS/kernel/src/mm/aspace/lifecycle/fault_around/batch.rs) · [批次回退](../os/StarryOS/kernel/src/mm/aspace/lifecycle/fault_around/batch/apply.rs)

### 2.4 私有文件映射的读缺页

`fault_around_window()` 同时检查本次访问和 VMA 的写权限。因此，即使线程只读，私有 RW 文件映射也会逐页处理。Linux 6.12.116 的 `do_read_fault()` 可以先尝试 `do_fault_around()`。单线程测量中两边的缺页数已相差约 16 倍，扩大邻页窗口又可能为稀疏读取安装大量用不到的页。[StarryOS 邻页条件](../os/StarryOS/kernel/src/mm/aspace/lifecycle/fault_around.rs) · [Linux 读缺页路径](https://github.com/gregkh/linux/blob/v6.12.116/mm/memory.c#L5287-L5324) · [密集与稀疏首次读对照](FILE-READ-PROBES-20261130.md)

## 3. 推荐补全顺序

并发主线按以下三个阶段推进。每阶段先证明自己的状态边界，再用第一节的同一负载复测。第 3.4 节的邻页实验可以与主线并行，单独保留开关或对照版本，以便区分减少陷入次数和降低单次提交成本的收益。

### 3.1 复用无关提交后的准备结果

先保留 MM mutex 串行 apply，限定到普通 4 KiB 空叶项的首次安装。计划重验要覆盖映射身份和权限、目标页及父表路径、swap、文件 backing 和重叠的 pending TLB 请求。相同的最终权限或空 PTE 无法证明中间没有撤销、替换再重建；需要能识别目标范围经历过这些变化。全局提交 epoch 继续服务调度器和退休协议。

用确定性交错验收：固定 A、B 在预先存在的末级表中对不同页完成 prepare，A 提交后 B 仍能用原候选成功，两个 slot 和 RSS 均正确。再在 B 提交前分别引入同页替换、撤权、discard 或未确认的 shootdown，确认旧候选被取消或等待确认，已发布的页保持有效。性能对照同时记录 prepare 次数、按原因区分的 Retry、成功叶数和耗时。

### 3.2 发布可独立读取的已提交根

让 writer 私有地构造 successor，在事务提交点发布可安全取得的 `Arc<VmaMap>`。读者取得根后即可查找 VMA；读取 swap 和 PTE 仍须遵守各自的同步协议。提交前失败继续保留旧根；已提交但 TLB 待确认的事务保留新视图和退休义务。读者从快照取得的权限须在安装点重验。

验收时暂停一个已构造 successor 的 writer，让 reader 在提交前、失败回退后和成功发布后分别查找同一地址。读者只能取得对应的已提交版本；持有旧根的 fault 在并发撤权结束后也不能安装旧权限。

### 3.3 开放已有末级表的异页安装

先覆盖已有末级页表、空 4 KiB PTE、无 swap 和无重叠 TLB 义务的路径。为页表页提供可证明生命周期的访问能力，明确同表叶项的互斥粒度；中间表挂接、THP 拆分和页表拆除保留结构同步。把可失败的所有者准备前移，让 slot、rmap、RSS 增量与 receipt 有明确提交点，失败只撤销本事务的增量。硬件可见的 PTE 若须撤回，先完成对应失效再释放资源。

验收需分别覆盖同一末级表和不同末级表的异页提交。用屏障固定一方在途、另一方提交，再向前者注入失败，核对后者的 PTE、slot、RSS、根和退休记录。另与 `munmap`、`mprotect`、fork 降权交错，确认写者能阻止新的重叠安装并等在途访问退出。跨线程进度、远程失效和回收应在 SMP QEMU 上验证。

### 3.4 独立验证私有可写映射的邻页读取

候选范围限定为读缺页、已驻留且 backing 有效的文件页，预装叶项只授予读权限。后续写入仍走 COW，保留 EOF、截断重验和稀疏读取的窗口约束。先核对首次写后私有内容与文件隔离，再分别测密集读取和稀疏读取的首次读耗时、实际安装页数及完整 map/read/unmap 周期。该组结果可独立决定邻页策略是否保留；异页 apply 的验收仍使用相同窗口策略比较。

## 4. 第一阶段实现

`AddrSpace::fresh_fault_epochs` 在原 MM mutex 内记录一段连续的提交。单页和只读邻页批次在完成 4 KiB 空叶安装后，才通过 `publish_fresh_base_faults()` 扩展这段记录。它用两个 `VmEpoch` 表示，无需逐页维护版本，也不增加每份 plan 的大小。

### 4.1 哪些候选可以继续安装

设记录为 `start..end`。计划的 epoch 与当前 epoch 相同时沿用原来的逐页校验。两者不同时，只在当前 epoch 等于 `end`、计划 epoch 落在该区间内时考虑复用。一次保护变更、解除映射、换入、页替换、大页安装或待确认提交都会让当前 epoch 越过区间。下一次普通缺页从新的提交基点重新记录。因此，即便 writer 恢复了相同权限和空 PTE，也无法把此前的旧计划接到新的一段上。

候选必须持有首次安装的 deposit，覆盖一个 4 KiB 页，计划和当前地址均无 swap。可跨 epoch 的 backing 限于持有帧的匿名 COW 后端，以及能在缓存读保护下重验页身份和文件长度的缓存 COW 页。仍须通过 MM 身份、repair 状态、VMA 覆盖及权限、原 PTE、待确认 TLB 范围和 deposit 父表路径检查。同址竞争或两个候选同时规划同一缺失父表时，后到者仍可能重试。准备阶段本身失败也继续采用原来的保守判定。[缺页校验与提交](../os/StarryOS/kernel/src/mm/aspace/mod.rs) · [backing 判定](../os/StarryOS/kernel/src/mm/aspace/backend/mod.rs)

### 4.2 确定性交错

现有 `mm_pin_fault_prepares_outside_and_publishes_through_the_live_mm` 在真实页表中预先建立共同的末级表。B 准备后，测试让 A 对另一空叶完成写缺页，再把 B 的同一份候选交回正常 apply。RV64 旧内核稳定到达断言，实际返回 `Retry`；验收要求返回 `Handled`，两个 PTE 都可写，slot 数和匿名 RSS 均包含两个新页，且无需远程 shootdown。反向交错在准备后对目标页撤写再恢复写权限，并提交另一个新页。此时旧候选必须返回 `Retry`，目标 PTE 保持空，其他页的 RSS 保留。[MmPin 内核回归](../os/StarryOS/kernel/src/mm/aspace/lifecycle.rs)

### 4.3 高编号核心上的配对结果

沿用第一节的 RV64 静态程序、数据、冻结 initrd 与 QEMU。基线从 `ae8c49b` 单独构建，其实际启动的内核 SHA-256 与第一节相同。每个版本启动两次，每次每档测三轮，表中为六个原生样本的中位数。每台 VM 以快照模式运行，12 个 vCPU 分别绑定宿主 152、154、…、174，模拟器线程使用 176、178；这些 vCPU 的同核 SMT 线程也由绑核器预留。[逐轮计时、计数与启动摘要](results/fault-reuse-20261201/summary.json)

| 线程数 | 基线首次读（ms） | 复用后首次读（ms） | 耗时变化 | 基线 pgfault 增量 | 复用后 pgfault 增量 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 141.95 | 154.56 | +8.9% | 4096 | 4096 |
| 2 | 185.83 | 186.26 | +0.2% | 7293 | 4096 |
| 4 | 2336.17 | 992.00 | -57.5% | 11932.5 | 4096 |
| 8 | 3839.55 | 1069.52 | -72.1% | 18288.5 | 4096 |

四线程和八线程的收益伴随重复缺页下降。单线程原来就没有跨 epoch 复用机会，本次测到耗时上升，复测归因见第 4.4 节。八线程完成同一工作量仍慢于单线程，MM 锁内的 apply 仍是串行的。

另在隔离检出中插桩，用宿主 CPU 120–143 分别运行严格 epoch 校验和允许复用的内核。八线程每轮均成功发布 4096 页。严格校验时，三轮中位数为 17646 次 prepare、13550 次 epoch 拒绝；复用时为 4096 次 prepare、3643 次跨 epoch 成功发布，三轮均无 Retry。其余线程数及 PTE/VMA、安装阶段的拒绝计数见同一份摘要。诊断计时不参与原生耗时比较。

RV64 内核测试通过 253 项，LA64 通过 256 项，均无失败和跳过。两架构用户态均通过 `test-private-cache-backing`、`mm-transition-safety` 与 `syscall-test-exec-cache`，覆盖私有写隔离、跨核权限变更、discard、文件截断与执行页重新映射。`cargo xtask clippy --package starry-kernel` 通过 168 项检查。LA64 在本阶段只做功能验证。

### 4.4 RV64 单线程回退

相同 epoch 下，`prepared_fault_is_current()` 会检查 repair 状态和 MM 身份，然后沿用原有的 PTE 与 VMA 校验。4096 页首次读的诊断窗口中，每页都完成首次安装，跨 epoch 的慢路径命中零次。在宿主 CPU 152 上，旧版从进入 apply 到完成校验的中位耗时为 1.31 ms，新版为 2.03 ms。该区间包含函数调用和原有检查。[校验路径](../os/StarryOS/kernel/src/mm/aspace/mod.rs) · [分段测量摘要](results/fault-reuse-20261201/buildstorm-single-thread.json)

最大的已定位差额在 `MutationGate::commit()` 移动事务回执时调用的两次 287 字节 `memcpy`。每次缺页各执行一次，两处合计在旧版两次启动中各耗时 2.12、2.15 ms，在新版各为 9.88、9.81 ms。两版复制循环的 10 条 RV64 指令逐字节相同。旧版循环完全落在一个 4 KiB 代码页内，新版循环从 `0xffffffff80e24fe8` 开始，位于下一页的分支 `0xffffffff80e25006` 向前回跳。QEMU 10.0.2 的 TCG 只对同页目标直接链接翻译块。独立来宾程序把相同指令分别放到这两种页内偏移，同一次启动交替测量，8192 次复制的中位耗时为 0.98 和 8.85 ms。[事务提交](../os/StarryOS/kernel/src/mm/aspace/mutation.rs) · [指令字节、地址与逐项结果](results/fault-reuse-20261201/buildstorm-single-thread.json)

OpenSBI 的启动 hart 在各次启动间会变，StarryOS 将它编为逻辑 CPU 0。复测在启动后把这个 hart 显式绑定到宿主 CPU 152、158、174，在每颗核心各做九次无探针测量。基线和新版恰有一对启动都以 hart 7 为主核，在宿主 152 上分别为 141.53 和 153.67 ms。另一份诊断构建仅将同 epoch 校验内联、跨 epoch 判定移出调用者，保留所有检查和发布记账，复制循环也随链接布局移回同页，两次启动在宿主 152 上测得 143.68 和 144.02 ms。内联属性可用于复核归因，后续构建仍需检查最终 ELF 中的循环地址。[逻辑 CPU 编号](../platforms/someboot/src/smp/cpu_iter.rs) · [各核心与启动的中位数](results/fault-reuse-20261201/buildstorm-single-thread.json)

另一份诊断构建合并了单页 apply 中的发布调用点，在发布完成后按原条件记账。该构建也让复制循环落回同页，两处复制合计降至 2.15 ms，但宿主 152 上的端到端中位数仍为 152.55 ms。代码布局还能改变其余路径的耗时，复制阶段的节省不能直接换算成整个缺页处理的收益。

### 4.5 BuildStorm 正确性

提交 `388c391` 使用比赛版 QEMU 10.0.2、8 GiB 内存和官方磁盘快照执行镜像内的 `/glibc/buildstorm_testcode.sh`。两个架构的工具链检查、小型构建和完整多核编译均成功，来宾脚本退出码均为 0。两台 VM 在互不重叠的高编号宿主核心上同时运行，各运行一次，表中秒数为脚本记录的编译耗时。[判分脚本](upstream/buildstorm/judge_buildstorm-glibc.py) · [镜像、内核与判分记录](results/fault-reuse-20261201/buildstorm-single-thread.json)

| 架构 | vCPU | 宿主 CPU 池 | 编译耗时（s） | 产物（字节） | 自动判分 |
| --- | ---: | --- | ---: | ---: | ---: |
| RV64 | 8 | 100–119 | 698.83 | 1,681,000 | 180/180 |
| LA64 | 12 | 120–147 | 542.58 | 1,714,568 | 180/180 |

## 5. 已提交 VMA 根的独立发布

注册 MM 时，`PublishedVmas` 从当时的映射初始化已提交根。写者在 MM mutex 内修改 `AddrSpace::vma_root`，保留当前事务的工作视图；持有 `MmPin` 的读者通过独立的短自旋锁取得已提交根的 `Arc`。AVL 查找在两把锁外进行，旧根的最后一次引用释放也在自旋锁外执行。[根的所有权与缺页入口](../os/StarryOS/kernel/src/mm/aspace/lifecycle.rs)

### 5.1 提交边界

`publish_vma_mutation()` 在事务回执生效后、同步服务 TLB 之前替换已提交根。提交前失败时读者仍取得旧根。提交后即使还有待确认的 TLB 请求，读者也已可取得新根，旧页的回收继续由原事务约束。只安装 PTE 的事务跳过根发布，因此嵌套的预填页操作也不会提前暴露外层事务的工作根。[事务提交](../os/StarryOS/kernel/src/mm/aspace/mod.rs) · [fork 清零策略](../os/StarryOS/kernel/src/mm/aspace/advice.rs)

`MmPin` 在 MM mutex 外定位目标地址，随后在锁内核对所持根与工作根。根相同时复用查找结果；等待锁期间若遇到新映射、撤权或解除映射，就在当前根重查，包括旧根查无映射的情况。swap、PTE、缺页计划和安装时的权限重验沿用原同步协议。第 3.3 节的异页 apply 仍需处理末级表和映射所有者的并发访问。

### 5.2 验证

`pinned_vma_readers_observe_only_committed_permissions` 在同一把写者 MM mutex 持有期间直接调用读者入口。用例覆盖注入提交失败、已构建只读工作根、撤权提交后等待 TLB 确认三个状态，检查旧快照持续可读，确认后旧写计划被拒绝，目标 PTE 仍为空。[内核用例](../os/StarryOS/kernel/src/mm/aspace/lifecycle.rs)

RV64 内核测试通过 254 项，LA64 通过 257 项，两者均为零失败、零跳过。两个架构还分别通过私有文件写隔离、跨核 MM 变更和执行页缓存三个用户态回归。`cargo xtask clippy --package starry-kernel` 通过 168 项检查。比赛版 QEMU 10.0.2 使用官方磁盘快照运行 BuildStorm，RV64（8 vCPU）和 LA64（12 vCPU）分别在 688.48 和 534.14 秒完成编译，两者来宾退出码均为 0，自动判分均为 180/180。[判分与绑核记录](results/vma-publication-20261201/summary.json)

### 5.3 热文件首次读

两次启动均使用第 4.3 节的 RV64 程序、冻结 initrd 和修复版 QEMU。12 个 vCPU 绑定同一组高编号宿主核心，每档六次测量均通过内容校验，每轮的 pgfault 增量均为 4096。上一阶段列取自第 4.3 节的六个历史样本。[逐轮结果与内核摘要](results/vma-publication-20261201/summary.json)

| 同一 MM 的线程数 | 上一阶段中位数（ms） | 独立发布根后中位数（ms） | 耗时变化 |
| ---: | ---: | ---: | ---: |
| 1 | 154.56 | 143.89 | −6.9% |
| 2 | 186.26 | 169.39 | −9.1% |
| 4 | 992.00 | 976.48 | −1.6% |
| 8 | 1069.52 | 1028.17 | −3.9% |

本轮实际启动镜像中的复制循环仍是第 4.4 节记录的十条指令，链接后的起点为 `0xffffffff80e24aa2`，回跳分支为 `0xffffffff80e24ac0`，同处一个 4 KiB 页。链接自然改变了布局，且两次启动的主 hart 分别为 10 和 6。因此表中记录整版内核的变化，无法单独量化锁外 AVL 查找贡献的时间。八线程完成同一工作量仍需单线程的约 7.1 倍。

## 6. 异页安装与私有文件读窗口

第 3.3 节的异页安装进入普通缺页路径，第 3.4 节的读窗口由 `venuos-private-read-around` 单独启用。沿用原调优配置可测量逐页安装，两份新增配置同时启用读窗口。[RV64 配置](configs/build-riscv64-qemu-private-read-around.toml) · [LA64 配置](configs/build-loongarch64-qemu-private-read-around.toml)

### 6.1 安装与撤回

`SharedAddrSpace` 在 MM 元数据锁内为已准备的空 4 KiB 叶项取得一个 PTE stripe。不同 stripe 的安装者各自预留反向映射容量并校验 backing，只对目标描述符执行一次写入。deposit 沿受保护的层级检查当前硬件根与末级表身份，再次确认目标为空。普通页表访问及结构变更等待全部在途安装退出，已登记的等待者阻止新安装者进入。[准入与等待](../os/StarryOS/kernel/src/mm/aspace/lifecycle/leaf.rs) · [单项页表操作](../memory/page-table-generic/src/table.rs)

slot、provider、RSS 和 epoch 回执仍在每个 MM 的元数据锁内提交。提交前失败时只还原自己的描述符，同步失效后才解除自己的 slot 或取消候选。无法确认失效的 MM 进入 repair，保留对应资源。内核交错测试分别在同一张和不同末级表内保留一个在途安装，使另一安装先提交，再注入失败并让等待者执行撤权、fork 与解除映射。[反向映射预留](../os/StarryOS/kernel/src/mm/aspace/objects.rs) · [回执与失败路径](../os/StarryOS/kernel/src/mm/aspace/lifecycle/leaf.rs)

### 6.2 私有文件读窗口

私有可写文件映射发生读缺页时，`fault_around_window()` 在普通访问模式下要求同一 VMA 中至少有一个相邻文件页已映射，顺序访问提示可直接打开窗口，随机访问提示逐页处理。邻页只使用缓存已驻留、安装时仍有效的 backing，并沿用 COW 后端的只读 PTE。首次写入随后按原写缺页路径产生私有内容。内核用例核对稀疏访问的驻留页数、随机提示、邻页权限以及写入后的文件内容。[窗口判定与内核用例](../os/StarryOS/kernel/src/mm/aspace/lifecycle/fault_around.rs) · [缓存页准备](../os/StarryOS/kernel/src/mm/aspace/backend/cow.rs)

## 7. 阶段性测试

提交 `1f57cc7` 在两个架构上执行内核与用户态回归。性能对照包含两个 RV64 构建，一个只启用异页安装，另一个同时启用私有文件读窗口。两者均在第 4.3 节的高编号宿主核心上运行，每种配置启动两次。上一阶段的计时取自第 5.3 节。[逐轮测量与运行环境](results/fault-leaves-20261201/summary.json)

### 7.1 同一地址空间的热文件首次读

每档六个样本使用同一份预热的 16 MiB 文件，共读 4096 页，全部通过内容校验。表中耗时单位为 ms，耗时与全系统 `pgfault` 增量分别取中位数。上一阶段和只启用异页安装的对照在每轮均产生 4096 次缺页。

| 线程 | 上一阶段 | 仅异页安装 | 异页安装与读窗口 | 开窗口后的 pgfault |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 143.89 | 136.03 | 87.83 | 130 |
| 2 | 169.39 | 220.07 | 68.90 | 131 |
| 4 | 976.48 | 1238.94 | 121.43 | 133 |
| 8 | 1028.17 | 1337.76 | 135.05 | 137 |

单独放开异页安装，四、八线程耗时分别比上一阶段增加 26.9% 和 30.1%。普通 plan 与结构写者共用等待入口，遇到任一在途安装就要等待；每个成功的异页安装还要先后取得准入和元数据提交两次 MM 锁。两处均是仍可定位的串行区间，各自占总耗时的比例尚未单独测量。诊断 feature 对元数据锁保留计时，原有的邻近 PTE 分布采样仅覆盖独占 apply 路径。[缺页计划](../os/StarryOS/kernel/src/mm/aspace/lifecycle.rs) · [准入和提交](../os/StarryOS/kernel/src/mm/aspace/lifecycle/leaf.rs)

加入读窗口后八线程耗时比上一阶段下降 86.9%，八线程仍比本版单线程慢 54%。第 1 节同负载下 Linux 的八线程历史中位数为 1.04 ms。本轮能确认密集访问减少陷入带来的整体收益，逐页对照也表明异页安装本身尚未带来多核加速。后续应先测 plan 等待在途安装及元数据提交的耗时，再决定如何让互不重叠的计划继续前进。

实际启动的逐页构建中，已记录的 `memcpy` 循环从 `0xffffffff80e37ffe` 回跳跨页；同时启用读窗口的构建中，循环从 `0xffffffff80e38010` 开始，回跳分支位于同页的 `0xffffffff80e3802e`。两份构建均自然链接。单线程对照同时包含代码布局变化，无法仅由耗时差分归因到同步路径。[已知模拟器影响](#44-rv64-单线程回退)

### 7.2 密集与稀疏读取

单线程分别顺序读取全部 4096 页和每隔 32 页读取一页。下表为两次启动的中位数，周期按每次启动的 mmap、首次读、munmap 三段求和，跳过其间的热读校验和探针。另起映射在首次读取前后读取进程 `RssFile`，两次启动测得相同增量。[分段计时程序](experiments/file-read-probes/probe.c)

| 访问 | 配置 | 首次读（ms） | 三段合计（ms） | RssFile 增量（KiB） |
| --- | --- | ---: | ---: | ---: |
| 连续 4096 页 | 逐页 | 135.95 | 168.08 | 16384 |
| 连续 4096 页 | 读窗口 | 86.91 | 117.01 | 16384 |
| 间隔读取 128 页 | 逐页 | 4.65 | 6.50 | 512 |
| 间隔读取 128 页 | 读窗口 | 4.61 | 6.46 | 512 |

密集访问的三段合计缩短约 30%。稀疏访问的驻留增量在两种配置下都对应 128 页。双启动的稀疏耗时接近，本轮不据此判定稀疏读取获得加速。

### 7.3 双架构正确性

RV64 内核通过 256 项，LA64 通过 259 项，均为零失败、零跳过。两者均实际执行异页安装中止和私有文件读窗口用例，并通过用户态的私有映射写隔离、跨核权限变更和执行页缓存回归。两个受影响软件包的 Clippy 共通过 174 项，增量宿主测试选中 26 个软件包并全部通过。宿主分区测试使用临时目录中的发行版 `sfdisk` 和 `libfdisk`。

比赛版 QEMU 10.0.2 在两架构官方磁盘的独立快照上运行 `/glibc/buildstorm_testcode.sh`，内存均为 8 GiB。两边的工具链、小型构建和多核完整构建均通过，来宾脚本退出码均为 0。表中每架构各运行一次，上一阶段耗时取自第 5.2 节。[官方自动判分脚本](upstream/buildstorm/judge_buildstorm-glibc.py)

| 架构 | vCPU | 宿主 CPU 池 | 上一阶段（s） | 本阶段（s） | 产物（字节） | 自动判分 |
| --- | ---: | --- | ---: | ---: | ---: | ---: |
| RV64 | 8 | 100–119 | 688.48 | 690.61 | 1,681,000 | 180/180 |
| LA64 | 12 | 120–147 | 534.14 | 538.80 | 1,714,568 | 180/180 |

双架构 Linux 对照、锁等待直方图和六张实测内核火焰图见[缺页并发综合测试](FAULT-PROFILE-20261202.md)。
