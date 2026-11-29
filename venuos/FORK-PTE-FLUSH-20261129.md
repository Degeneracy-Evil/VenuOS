# RV64 fork 子页表失效实验

本轮沿 [剩余差距调查](SFENCE-RESIDUAL-20261129.md) 检查 COW 子页表构建的刷新。候选只在显式启用 `venuos-fork-defer-flush` 的 RV64 配置中生效；三轮官方 QEMU 无探针对照的中位数从 671.20 秒降至 661.65 秒，约少耗时 1.42%；独立计数确认 SFENCE 总数从 6,222,924 降至 2,633,602，减少 57.68%。原 SIGBUS 独立跟踪。

## 1. 问题与选择

`CowBackend::clone_map` 从父 MM 收集驻留叶项，为新的子页表逐项调用 `map_page`，其 `MapConfig::flush` 固定为 true。旧入口计数将数百万次递归映射指向 fork，但不能用旧次数直接预测当前收益。

### 1.1 成功标准

成功意味着在官方 QEMU、官方原始磁盘、固定十二核与 8 GiB 下，保留 fork/COW 可观察内容和权限隔离，并用独立计数确认失效数量下降，再以三个交错配对样本检查完整编译收益。默认配置不启用本实验，其他体系结构保持原路径。十二核用于延续既有同核 Linux 对照；不将它写成官方 RV 八核成绩。

### 1.2 替代方案

不改内核只能保留已知失效成本；修改 QEMU 仅能诊断精度影响，不能产生官方环境收益。全局修改 `map_page` 会影响已激活 MM，无法依据本轮局部证明安全省略。惰性文件页表复制会改变页面继承与强所有者责任，风险和范围更大。本轮复用既有 `MapConfig`，仅修改 COW fork 子叶构建，保留其他后端和既有回滚。检索了本地历史、全部 `clone_map` 调用方，以及上游开放 PR 中的 `sfence`、`clone_map`、`fork TLB` 和 `flush=false` 意图；未找到同等子页表刷新实现。命中的板端自编 PR #2521 处理应用部署，与该机制无关，检索记录随实验归档。

## 2. 所有权与首次安装

正确性取决于子页表何时成为硬件可用根，以及父共享页的写权限何时撤销。该改动属于内存管理高风险实验，不能把构建或功能测试通过当作领域独立设计审查。默认关闭的候选不代表已获合入认可。

### 2.1 子 MM 发布

`AddrSpace::try_clone` 创建新的空 `PageTable`，在私有 `Arc<Mutex<AddrSpace>>` 内完成 `clone_map`、VMA、MappingSlot、RSS 和 rmap 构建。父写保护通过 `apply_fork_parent_mutation` 提交并等待原活动核失效确认；子回执提交成功后才返回 Arc。`CloneArgs::do_clone` 随后复制内核映射，创建 `MmHandle` 和任务，最终发布可运行任务。`CLONE_VM` 分支共享原 MM，不经过本候选。

逐叶构建子 PTE 时父 PTE 还没有降权；当时执行的 SFENCE 没有子根参数，也不能替代后续父降权后的失效。RV64 通用映射刷新使用全 ASID 地址失效，在官方 QEMU 中进一步清理当前 hart 的全部软件翻译缓存，因此构建子页表会反复驱逐正在执行的父 MM 翻译。

这一顺序将候选省去的构建期刷新与必须保留的父降权、首次安装失效分开。失败路径始终不把未完成子根交给任务执行。

```mermaid
flowchart TD
    A[创建空子根，尚未安装] --> B[构建 COW 叶与所有者，候选省逐叶刷新]
    B --> C[完成所需父 COW 降权与同步失效]
    C --> D[完成子元数据发布，返回子 MM]
    D --> E[复制内核映射并发布任务]
    E --> F[首次安装 SATP，失效传入 ASID]
    F --> G[子进程进入用户态]
    B -. 构建失败 .-> X[子根保持不可达，沿用原清理]
    C -. 发布失败 .-> X
```

调用方对父 MM 的互斥锁排除并发元数据改动；子锁在返回前释放，任务和调度队列的锁建立跨核发布顺序。候选不引入新状态、所有者、锁或原子变量。`CowChildCloneTransaction` 的失败清理和 `abort_unpublished_clone` 原样保留；父 MappingSlot 持有页面，子所有者发布失败仍走原回滚。

### 2.2 RV64 硬件边界

`RuntimeMmOwner::prepare_activation` 经 activation lease 进入 runtime 的安装边界。`commit_user_address_space_activation` 按 CPU 跟踪对象的身份判断同一 MM；新 MM 使用独立对象，即使根物理地址复用也属于不同身份。`hardware_root_install_required` 对不同身份强制安装，不仅比较根地址。`axruntime::thread::address_space` 在切换身份时调用 `install_user_address_space`；RV64 写 SATP 后总是失效传入 ASID，零标签执行完整失效。首次安装和复用旧数值 ASID都经过该边界；同一身份的后续延迟激活优化不允许跳过新 MM 的首次安装。PTE 写入经子互斥锁和任务/队列发布的 release/acquire 顺序对目标 CPU 可见，目标 CPU 再执行安装后的 SFENCE；没有仅靠引用计数或 Relaxed 计数宣称发布已完成。

`Rv64Pte::new_page/new_table` 不生成 G 位，因此这些新建用户叶项受传入 ASID 的失效覆盖。构建时子根从未装入任何 CPU 的 SATP；仅经直映地址写页表内存不会让硬件以它为根遍历。即使存在历史标签翻译，首次安装的 SFENCE 仍负责清除，而非要求构建阶段按父进程当前 ASID逐页清理。此证明不依赖 Svvptc；需在扩展开、关条件运行同一候选。

参考 [RISC-V 20240411 Supervisor ISA](https://github.com/riscv/riscv-isa-manual/blob/20240411/src/supervisor.adoc) 的 SATP、ASID 和 SFENCE.VMA 规则。这里只改变没有硬件激活者的子叶准备，不改变已有翻译降权、解除映射或页框退休协议。

### 2.3 Linux 对照

[Linux v6.12.116 的页表复制](https://github.com/gregkh/linux/blob/v6.12.116/mm/memory.c) 在 `__copy_present_ptes` 中写保护父 COW PTE，然后通过 `set_ptes` 写子叶。[RV64 set_ptes](https://github.com/gregkh/linux/blob/v6.12.116/arch/riscv/include/asm/pgtable.h) 对可执行映射处理指令缓存并存储 PTE，没有为每个子叶执行 SFENCE；[dup_mmap](https://github.com/gregkh/linux/blob/v6.12.116/kernel/fork.c) 在结束时仍对父 MM 调用 `flush_tlb_mm(oldmm)`。这提供相同职责分离的上游依据，不代表两边页表复制与所有权模型完全一致。

## 3. 实现与验证

`venuos-fork-defer-flush` 默认关闭，候选配置 `configs/build-riscv64-qemu-fork-defer-flush.toml` 在原 `mprotect-fresh-pte` 配置上仅增加此特征。COW 克隆对合法父叶的相同地址、物理页、大小、权限使用既有 `PageTable::map`，只将 flush 设为 false；其余条件仍调用原 `map_page`。`collect_occupied_leaves` 从页表层级取得完整叶大小，并拒绝跨出 VMA 的叶；walker 返回叶基址，原 PTE 保存按叶大小对齐的物理页。因此此调用点不依赖 `map_page` 额外的向下对齐或页大小纠正。

### 3.1 功能证据

复用已有 `cow_try_clone_publishes_parent_and_child`、COW 子构建资源回滚、父降权提交回滚等 ktest，以及真实 SMP `mm-transition-safety` 和 `private-cache-backing`。前者证明所有者与失败状态，后者经用户态 fork 证明子内容、父隔离、权限和文件页继承。另复用 `bugfix-clone3-badsize` 的原始 clone3 私有 MM 创建，覆盖该入口到同一 COW 构建链的真实执行。性能优化前后功能都应通过，不将旧实现的功能成功误写成回归红灯。

候选已通过 `cargo fmt`、定向固定工具链 rustfmt、`cargo xtask clippy --package starry-kernel` 与实际 ktest；系统测试通过 `cargo xtask starry test qemu --fixed-elf` 运行冻结候选，保留原用例失败规则。没有新业务规则缺口时不新增镜像测试或仅检查布尔值的单元测试。

### 3.2 性能与回滚

无探针编译与指令计数串行分离，QEMU 使用未修改官方二进制并始终明确 `svvptc=on`。对照为前轮冻结 Svvptc 候选，生产 Rust 与本轮基线一致；候选另存 ELF、BIN、符号归档、配置与源码差异摘要。三个配对交错调换顺序，报告全部失败、单次值、中位数和离散范围。

回滚只需选择未启用特征的原配置，不涉及磁盘格式、持久状态或用户 ABI 迁移。测试未通过或收益未确认时，不将候选升级为选定生产配置。合入前仍需领域审查。

## 4. 实验记录

功能与性能证据分开保存。全部编排阶段均已完成；可归档状态见 `results/fork-pte-flush-20261129/checks/pipeline-state.json`。RV64 四核内核测试 253/253 通过；冻结候选的 `mm-transition-safety` 与 `test-private-cache-backing` 在 Svvptc 关、开两种条件均通过，两份相同的预编译测试二进制在 Linux 6.12.116 上也通过。原始 clone3 私有 MM 用例在候选和 Linux 上使用同一个静态 RV64 二进制及私有镜像，两边均通过。

### 4.1 构建与静态检查

固定 `nightly-2026-09-04` 的 `cargo fmt` 和对 COW 源文件的定向 Rustfmt 已通过。开启候选的 RV64 release 构建已完成，ELF 为 `dfd70601eb053c22a90d14df5db3f21759f080c2f0fb5fe6d75cea7b5a60a73b`；`cargo xtask clippy --package starry-kernel` 的 168 个配置组合全部通过。

### 4.2 无效快照

首次冻结误把主构建阶段的 done 日志当成整个任务退出，带入尚未更新的 AXBT/AXKS。该流程在运行测试和计时之前停止，快照明确标记无效并保留原 manifest；完整构建进程退出后重新冻结，ELF/BIN/AXBT/AXKS 均与最终构建文件逐一核对。这个工具编排错误不计为候选功能失败，也不参与性能数据。

### 4.3 原生完整编译

六次无探针运行全部通过官方脚本和 judge，输入摘要及物理绑定复核均通过。三个配对按基线/候选、候选/基线、基线/候选交错；以下按配对列出，避免顺序影响被混入标签。

| 配对 | 原 Svvptc 基线 / 秒 | fork 候选 / 秒 | 候选少耗时 / 秒 |
| --- | ---: | ---: | ---: |
| 1 | 667.84 | 667.72 | 0.12 |
| 2 | 671.20 | 660.40 | 10.80 |
| 3 | 674.52 | 661.65 | 12.87 |
| 各组三次中位数 | **671.20** | **661.65** | **9.55** |

中位数差对应 **1.42%** 的时间下降，逐对差额的中位数为 10.80 秒，两种统计不能混为一项。基线极差为 6.68 秒，候选极差为 7.32 秒；首对几乎没有墙钟收益，因此不把三轮点估计称为稳定上限。该收益明显小于前轮诊断 QEMU 失效精度筛选的 57.71 秒，不能按失效次数比例分摊耗时，也不能将两种干预直接相减定价。

### 4.4 宿主 CPU 工作量

复用无探针运行期间的宿主进程采样，对编译开始和结束输出之间的 CPU 百分比作区间积分。它包含 QEMU 模拟用户态、内核及设备的总工作，采用约一秒采样，存在输出边界与采样间隔误差，不能当作访客或内核 CPU 时间。

| 配对 | 基线 QEMU CPU 秒 | 候选 QEMU CPU 秒 | 候选少用 CPU 秒 |
| --- | ---: | ---: | ---: |
| 1 | 2464.47 | 2434.33 | 30.14 |
| 2 | 2460.17 | 2434.45 | 25.72 |
| 3 | 2469.03 | 2441.60 | 27.43 |
| 各组三次中位数 | **2464.47** | **2434.45** | **30.02** |

候选整体 CPU 工作量点估计下降约 1.22%，三对方向一致；第一对的平均有效宿主核占用由约 3.681 降至 3.637，墙钟差额几乎归零，与并行重叠或调度时序抵消部分工作量收益相容。这不是某条调度路径的独立耗时证明，也不能把这 30 CPU 秒全部单列为 SFENCE 指令成本。

## 5. 剩余失效来源

完整指令计数在六次无探针计时之后串行执行，使用原有标记镜像中的同一完整编译命令。全权限计数器与源码位置计数器各自通过精确校准，窗口使用同一对开始、结束标记；探针运行的耗时不参与第 4 节性能比较。

### 5.1 全权限计数

全权限计数避免把 Linux 固件中的 SFENCE 漏掉。基线复用前轮官方 QEMU 的独立完整编译窗口，不是与本轮候选同步的逐指令重放；微小差额还会受调度和映射量影响。

| 指令类别 | 前轮 Svvptc 基线 | 本轮 fork 候选 |
| --- | ---: | ---: |
| S 模式 SFENCE，全地址编码 | 39,955 | 45,305 |
| S 模式 SFENCE，地址编码 | 6,182,969 | 2,588,297 |
| M 模式 SFENCE | 0 | 0 |
| 全权限 SFENCE 合计 | **6,222,924** | **2,633,602** |
| S 模式 FENCE.I | 2,763,157 | 2,756,412 |

SFENCE 合计少 3,589,322 次，即 57.68%；U 模式、保留权限级、M 模式的 SFENCE 和全部 SINVAL 仍为零。候选的全部内核源码位置计数与全权限计数在此窗口完全闭合：22,230 次全地址全 ASID、23,075 次全地址指定 ASID、2,588,297 次地址形式，全数合为 2,633,602。两个独立探针一般可能存在跨核标记窗口微差，本次没有观察到。

clone/clone3 共 1,857 次入口全部匹配父返回，pending 和 collisions 均为零；173 次私有 MM clone 均成功。其余为 5 次 clone 与 1,679 次 clone3 共享 MM 创建，未发现参数解读失败或创建错误。该计数证明本次工作负载的创建结果，不是全部 clone flag 组合的 ABI 认证。

### 5.2 源码位置

按冻结候选 ELF 的可执行段逐项核对指令原字，并将 36 个实际执行位置映射到符号及 DWARF 内联链。下表按 SFENCE 所在机器函数归类，彼此不重叠，合计与全权限计数完全一致。

| 源码位置 | SFENCE 次数 | 语义与可删除边界 |
| --- | ---: | --- |
| `Frame::map_range_recursive` | 1,470,543 | 通用新叶建图仍请求立即刷新；必须进一步区分首次安装和活动 MM |
| `flush_tlb_range_thunk`、`flush_tlb_range_on_cpus_with` | 646,482 | 本地及 IPI 接收端的范围失效，含 20,435 次全地址编码；不能整体取消 |
| `AddrSpace::apply_protection_unpublished` | 201,378 | 权限事务内的 `protect_page`；MM 可能正处于活动状态 |
| `AddrSpace::apply_prepared_page_fault` 内联替换链 | 124,087 | `remap_page`、break-before-make 与替换收尾，涉及已有翻译 |
| `MmPin::handle_page_fault_result` | 90,880 | 非 `NotMapped` 前像的缺页收尾，仍调用原 `update_mmu_cache` |
| `AddrSpace::try_clone` 内联父降权 | 75,362 | `apply_fork_parent_mutation` 的父 PTE 保护，本轮明确保留 |
| `commit_user_address_space_activation` | 23,075 | 安装传入 MM 后按 ASID 失效，承担首次使用及标签复用责任 |
| 根释放、内核根共享、大页拆分 | 1,795 | 分别 1,092、399、304 次，保留原责任 |

源码位置可以回答“在哪里执行”，不能自动给出完整上层调用链。147 万次递归建图的 RA 全落在递归函数自身，当前探针没有继续向上展开。前轮入口计数将约 147 万次指向 `CowBackend::alloc_new_at_sized`，数量接近并提供下一步线索，但不是本轮候选的精确逻辑调用方拆分。`CowBackend` 的新页分配、文件 run 填充及其他后端仍存在 `map_page`；不得把这一行全部算作 fork 残留。

`apply_protection_unpublished` 的 unpublished 表示权限修改尚未作为事务提交，不表示它持有从未安装的 MM。它由正常 `protect_with_reported_flags` 路径调用，必须保留活动核上的旧权限失效。不能按函数名将 201,378 次归成可直接删除的加载器刷新。范围失效探针的 RA 只提供机器继续执行位置，例如 `commit_mutation_classified` 或 IPI handler，不是完整 Rust 栈，也尚未逐笔区分 mprotect、munmap、COW 等发起原因。

本轮能安全局部省略的是未安装子根的逐叶刷新。剩余建图可继续检查新 PTE 的前像证明与 Svvptc 可见性；权限和替换路径则应研究重复刷新合并、范围批处理及发送目标，不能用 Svvptc 消除已有有效翻译的撤销。每次地址形式 SFENCE 在官方 QEMU 仍会放大全量缓存清理，但其实际收益还取决于执行时是否已有热翻译与是否位于编译关键路径。

## 6. 兼容性与差距

候选保持私有 MM 的内容、所有者与权限隔离，只调整新子根构建的本地失效时机。这里的兼容性结论仅覆盖本次受影响的 RV64 私有 MM 创建路径，不扩展为全部 clone flag、命名空间、凭据或其他体系结构的完整审计。

### 6.1 系统调用对照

两个入口最终汇入相同的私有地址空间所有者，但参数检查入口不同，因此分别列出。RV64 没有本次需要另列的独立 fork/vfork 系统调用；用户态 fork 经 clone，`CLONE_VM` 则不进入候选分支。

| 系统调用/编号 | Linux 基准与稳定链接 | Linux 可观察语义 | StarryOS 入口与调用链 | 实现结论 | 测试与证据 |
| --- | --- | --- | --- | --- | --- |
| clone / RV64 220，私有 MM | [Linux v6.12.116 copy_mm、dup_mmap](https://github.com/gregkh/linux/blob/v6.12.116/kernel/fork.c) | 子 MM 继承映射内容，私有写不影响父进程；父返回子 PID，子返回零 | `sys_clone → CloneArgs::do_clone → do_clone_in_cgroup → AddrSpace::try_clone → CowBackend::clone_map`；父、子分别持有 MM | 正确 | 候选 Svvptc 开／关的 SMP 内存与私有文件页系统测试通过；相同二进制在 Linux 通过；COW 所有权及回滚 ktest 通过 |
| clone3 / RV64 435，私有 MM | [Linux v6.12.116 clone3、kernel_clone、copy_mm](https://github.com/gregkh/linux/blob/v6.12.116/kernel/fork.c) | 经结构参数创建私有 MM，子进程可执行并正常退出；返回值与继承责任同私有 clone | `sys_clone3 → CloneArgs::try_from → do_clone_in_cgroup → AddrSpace::try_clone → CowBackend::clone_map`；与 clone 共用 MM 构建及发布 | 正确 | 原始直接 clone3 用例在候选项目测试入口和 Linux 上使用同一静态 RV64 二进制，父返回及子正常退出均通过；共用 COW 构建另由内核及 SMP 系统测试覆盖 |

参数检查、用户结构复制、错误返回和调度发布位置均未改动。clone3 的直接用例证明该入口实际经过私有 MM 创建，未单独枚举全部继承内容；内容及 COW 隔离由共用构建链的直接 MM 测试证明，不能把这些证据描述成对所有 clone3 组合的覆盖。

### 6.2 与 Linux 的余量

候选 661.65 秒仍比前轮同十二核官方 QEMU Linux 单次 560.22 秒多 101.43 秒，约慢 18.11%；比历史 Linux 三轮中位数 567.32 秒多 94.33 秒，约慢 16.63%。这两组是独立历史参照，本轮没有再运行三对 Linux 完整编译，不能宣称得到同步测量的精确系统间差额。当前 SFENCE 总数约为前轮含固件 Linux 995,668 次的 2.65 倍，次数比仍不是耗时比。

保留默认关闭的候选和复现实验配置，原选定生产配置不变。1.42% 点估计和三对 CPU 工作量减少支持继续评估此局部机制；它尚不能解释余下近百秒，也不构成稳定性能上限。未完成实体硬件验证、真实 ASID 代际回绕压测和合格领域独立审查；扩大启用范围前仍需这些证据。原关闭 Svvptc 的 rustc SIGBUS 保留原记录，不声称定位或修复。

## 7. 证据复核

结果目录保存运行入口、输入摘要、原始输出、计数、符号化和状态。大型内核、磁盘与 QEMU 二进制保留在本地日志目录，归档存其摘要，不将生成的运行资产复制进仓库。

### 7.1 冻结输入

所有六次计时使用 QEMU SHA256 `fd06fc48621ee070a0ab32425c636616a3da7e5e2c875012f3b02ab57a694704`，原始磁盘 SHA256 `d74e436522f5946ca17280a7a25f17dbb6604b71fe675bb8a021ce8e849b334c`，显式原 OpenSBI 固件摘要 `0e6f495e3313e6e2a6e7d5a5dd613a76623bc65c230b6058bb60c372331ef12c`。基线 ELF 为 `c62ef45bbe9e4bddb01079a93368cf7fb021dae12cfac02d06aa303a79e2c42e`，候选 ELF 为 `dfd70601eb053c22a90d14df5db3f21759f080c2f0fb5fe6d75cea7b5a60a73b`，冻结发生在完整任务退出之后。

物理 CPU 使用 NUMA 1 的 90、92 至 112 共十二个 vCPU 核及 114/116 模拟器核，并预留各自 SMT 兄弟；不强制 NUMA 内存绑定。每次磁盘为原始输入的私有副本，缓存预条件剩余驻留字节为零。计时不加载插件、不连接 GDB，也不并行构建或运行其他 VM。

### 7.2 复现入口

从仓库环境进入后，使用下列项目入口构建显式实验配置。完整编译驱动及固定输入由 [运行计划](results/fork-pte-flush-20261129/timing/plan.json)、[测量驱动](results/fork-pte-flush-20261129/checks/measure.py) 和每轮命令记录约束；不要用带探针结果代替原生计时。

```bash
. venuos/env.sh
cargo xtask starry build --arch riscv64 -c venuos/configs/build-riscv64-qemu-fork-defer-flush.toml
cargo xtask clippy --package starry-kernel
```

完整结果见 [统计摘要](results/fork-pte-flush-20261129/summary.json)、[源码位置解码](results/fork-pte-flush-20261129/checks/count-site-analysis.json) 与 [Linux 功能对照](results/fork-pte-flush-20261129/checks/linux-functional-result.json)。日志和差异按 `compression-index.json` 无损 gzip 压缩，解压摘要与全部归档文件摘要分别在该索引和 `sha256.json` 中。驱动中的绝对日志路径对应本机实验目录，移机复现需要恢复冻结大文件并按 manifest 校验。
