# BuildStorm 性能优化验收

本报告记录选定实现的官方 `BUILDSTORM_COMPILE` 耗时、产物来源和验证边界，供复测与后续审查使用。

## 1. 正式结果

分支 `perf/mossos-20261123` 的选定生产源码为 `b03b67f1b25c04e35dddbe0e885f4035bfaa9c26`。本报告只处理 BuildStorm，CAgent 按用户要求后续处理。全部统计来自该同一源码的冻结产物，最后的文档提交不改变计时实现。分支验证提交为 `2f1cf6362fea36a1c529516b05c0138c7a5d23fa`，与选定生产源码仅有六条test+axtest函数内断言及实验文档差异；生产与测试来源分别登记。

### 1.1 完整编译耗时

计时取官方 `BUILDSTORM_COMPILE` 的 `elapsed_s`。RV64 多个完整样本取中位数，LA64 单对结果单独标明；耗时减少按同架构 MossOS 对照计算，表中完整样本的自动判定项全部通过。

RV实际完成Venuos两次、MossOS三次。表中列出真实样本中位数；任意第三个有效Venuos耗时x都满足 median(v1,v2,x)≤max(v1,v2)=741.44 s≤Moss三次中位数750.87 s。因此三次Venuos中位数的最坏上界仍至少减少1.26%，省略不改变判定的第三候选；它未计作完整样本。

| 架构 | 完整样本数 V/M | Venuos/s | MossOS/s | 耗时减少 |
| --- | --- | --- | --- | --- |
| RV64 | V2 / M3 | 739.61 | 750.87 | 1.50% |
| LA64 | V1 / M1 | 567.30 | 676.60 | 16.15% |

实际先后顺序、全部有效配对及独立参考组均保留。开发筛查、其他源码的历史成绩和未完成运行不混入此表。

| 架构/运行组 | 顺序 | Venuos/s | MossOS/s |
| --- | --- | --- | --- |
| RV64 / 1 | Venuos → MossOS | 737.78 | 731.78 |
| RV64 / 2 | MossOS → Venuos | 741.44 | 750.87 |
| RV64 / 3 | MossOS | 取消，未计样本 | 754.85 |
| LA64 / 1 | MossOS → Venuos | 567.30 | 676.60 |

### 1.2 固定输入

使用官方 QEMU 10.0.2、官方原始磁盘的独立副本及快照，RV64 为8核、LA64为12核，内存均8GiB。每次启动前连续两次 mincore 为零，同架构实际 vCPU、emulator、保留物理核心及宿主内存政策一致；全部运行串行，计分期间没有并行构建、其他VM或profiling。磁盘、内核及QEMU在前后校验，完整机器记录见 [验收数据](results/buildstorm-20261124.json)，其中保留宿主捕获的编译起止时间戳，便于交叉核对官方耗时。

CPU固定在同一NUMA节点，宿主内存仍用默认政策，没有强制NUMA内存绑定。MossOS来自参考仓库的独立工作树，源提交及已有补丁摘要均登记；它因SHN_XINDEX构建问题关闭DWARF，Venuos保留strong SSP、完整DWARF、frame pointer、PIE、通用ISA及原用户返回指令同步。结果限定于本机QEMU和此官方负载。RV64收益较小，LA64仅一对样本，不据此推断其他负载收益或长期稳定性。

MossOS参考在补测中有一次proc_macro归档失败，报告对象文件长度为零，根因未定位；原串口、判定与失败记录保留在 [参考失败记录](logs/mossos-20261123/MOSS_REFERENCE_FAILURE-20261124-2042.json)。该次没有完整成功耗时，统计不纳入；随后仅对相同输入作一次复测，完整成功才进入样本。

## 2. 保留的优化

本轮从ELF装载、缓存、执行上下文、分配器到MM事务连续筛选，保留能够通过行为证明并取得组合收益的实现。完整实验、负结果和撤回原因见 [迭代记录](MOSSOS-PERFORMANCE.md) 第1至102节。

### 2.1 装载和运行时

`ElfLoader::map_elf` 对带解释器的动态映像按需映射，内核重定位仅沿原无解释器路径执行；不可变ELF缓存条目保活后释放全局缓存锁。缓存批量读取、CPU绑定复用、执行上下文桥接及分配器局部访问沿原所有者边界减少重复工作，保留对应接缝和真实回归。

公共 `ax_cpu::interrupt::save_and_disable_irqs` 由 `thread/runtime_impl.rs` 的IRQ入口消费；返回旧使能位，CPU本地运行时负责按嵌套次序恢复。`cfg_select!` 在CPU层唯一选择后端，只有一个具体动作，未新增trait；寄存器细节保留在架构私有层。共同机制与保留差异如下。

| 架构 | 私有原语或既有回退 | 共同契约与所有者 | 验证范围 |
| --- | --- | --- | --- |
| RV64 | `save_and_disable_irqs_native`：`csrrci sstatus,SIE` | 保存原SIE、关闭本地IRQ；CPU运行时恢复 | 目标编译、既有IPI/抢占回归、本轮真实运行 |
| LA64 | `save_and_disable_irqs_native`：`csrxchg CRMD,IE` | 保存原IE、保留其余CRMD位；CPU运行时恢复 | 目标编译、既有IPI/抢占回归、本轮真实运行 |
| AArch64 | 原 `irqs_enabled/disable_irqs` 组合 | 同一bool与嵌套恢复契约，DAIF差异在后端 | 目标编译；本轮未运行该架构 |
| x86_64 | 原 `irqs_enabled/disable_irqs` 组合 | 同一bool与嵌套恢复契约，RFLAGS/CLI差异在后端 | 目标编译；本轮未运行该架构 |

上层调用者不传架构名称；原内存clobber、中断恢复顺序和owner约束保持。条件IRQ写入、可选原生配对provider等负实验的撤回边界另见迭代记录，不把它们计入当前实现。

### 2.2 内存事务

`VmaMap::with_permissions` 复用私有successor和原兼容合并，`fragment_with_permissions_merging_left` 在原坐标验证与can_merge_with成立后直接构造最终Arc，减少临时片段。严格fresh匿名保护复用原NoPending发布协议；`apply_fresh_anonymous_protection_unpublished` 在已证明保护叶为空且无拆分时仅更新原VMA successor，省去必为空的backend操作。

原完整NONE/RW `MappingPreimage`、前后graph snapshot及图差、slot/rmap/RSS、页所有者、本地刷新、CPU footprint、mandatory失败回滚与pending/repair门禁保留。93的单owner临时批次快路/发布增量返回与94的后端借用/精确空前像构造已撤回；最终只据本节选定实现的完整结果判断性能。

## 3. 复现和验证

计时产物按源码、配置和架构独立冻结；通用target目录可能被另一架构的后续构建更新，复测使用本节明确的冻结目录。

### 3.1 配置与产物

RV64使用 [fresh-PTE配置](configs/build-riscv64-qemu-mprotect-fresh-pte.toml)，LA64使用 [heap-prefault配置](configs/build-loongarch64-qemu-heap-prefault.toml)。本地产物分别为 [RV64内核](logs/mossos-20261123/frozen92-original-rv64/assets/rv64/starryos.bin) 和 [LA64内核](logs/mossos-20261123/frozen92-original-la64/assets/la64/starryos.bin)，同目录包含实际ELF、AXBT、AXKS和重新打包校验的符号CPIO；LA64还保留真实UEFI启动资产。摘要全部登记在验收数据中。

在空闲测试环境、仓库根目录执行以下命令可重跑官方计时，每次使用新的输出目录。

~~~sh
. venuos/env.sh
python3 venuos/scripts/run-frozen-buildstorm.py venuos/logs/mossos-20261123/frozen92-original-rv64 venuos/logs/mossos-20261123/recheck92-rv64 --arch rv64 --node 1
python3 venuos/scripts/run-frozen-buildstorm.py venuos/logs/mossos-20261123/frozen92-original-la64 venuos/logs/mossos-20261123/recheck92-la64 --arch la64 --node 1
~~~

正常生产入口为 `cargo xtask starry build --config <配置>`；本轮LA64通过保存的 `la92-prepare-qemu.toml` 使用 `uefi=true,to_bin=true` 的正常 `cargo xtask starry test qemu` 生产、实际启动，完整退出后才冻结。实际命令与来源保留在本地 `logs/mossos-20261123/`。

### 3.2 完成的检查

选定源码通过RV64的253项真实QEMU内核测试、164项starry-kernel Clippy检查组合、双架构实际生产构建及MM转换系统回归，以及RV原文件能力两项与匿名arena三项。格式化、差异和接缝检查通过；具体证据分别为 `native-select92-green.log`、`clippy-select92.log`、`verify92-rv64.log`、`prepare-la92-sequence.log` 及各系统日志；同内核独立arena完整串口另保留在 `arena-bench/ven92/rv64-1/console.log`。历史解释器按需驻留修复保留同输入旧实现失败、Linux与修复后通过的证据。

开发期间根据局部反向证据撤回或跳过无收益实验；93的Moss后续受控中止单独保存，只有选定92完成的完整样本进入正式统计。高风险MM实现的独立领域审查仍是上游合入前置，当前交付为实验分支。

第三候选已启动但尚未完整时，上界证明成立后跳过剩余候选运行；旧编排的受控中止单独记录，不是内核或测例失败。后续LA由独立编排实际完成，数据只包含真实完整运行。

## 4. 系统调用范围

性能达标与Linux兼容性分别判断。下表只覆盖本次相关路径，缺少直接系统证据的入口不据构建或正常负载通过宣称完整兼容。

### 4.1 语义与证据

编号分别列出RV64和LA64，Linux语义固定对照v6.12源码，实际同输入系统程序使用Linux6.12.116。表中保留架构、参数与状态差异，所有计数只指已经执行的验证。

| 系统调用/编号 | Linux 基准与稳定链接 | Linux 可观察语义 | StarryOS 入口与调用链 | 实现结论 | 测试与证据 |
| --- | --- | --- | --- | --- | --- |
| mmap/RV222,LA222：私有匿名内容 | [v6.12 mmap](https://github.com/torvalds/linux/blob/v6.12/mm/mmap.c) | 私有匿名初始内容为零，父子写隔离；固定替换保留准确范围 | sys_mmap → map_with_permissions_mode_classified → 进程 AddrSpace/VMA、CowBackend | 正确 | 92 双架构 MM、RV arena 三项；同一 arena 的 Linux 系统对照三项通过；仅限这些路径 |
| mmap/RV222,LA222：文件与驻留策略 | [v6.12 mmap](https://github.com/torvalds/linux/blob/v6.12/mm/mmap.c) | 文件范围与权限受约束；驻留可随 fault、预取和回收变化 | sys_mmap → File/Cow backend → 共享文件页域与进程 slot；有界可选预填充 | 无法确认 | 原 exec-cache/内核回归及完整编译覆盖正常访问；没有全部 flags/错误顺序的直接对照 |
| munmap/RV215,LA215：内容与范围 | [v6.12 mmap](https://github.com/torvalds/linux/blob/v6.12/mm/mmap.c) | 撤销目标范围，保留范围外内容及父子私有页 | sys_munmap → AddrSpace::unmap → VMA successor/PTE/slot/receipt；进程 MM | 正确 | 92 双架构 MM 的 protect/discard/unmap 与保留页内容；253 native 验证拆分和回滚；限这些路径 |
| mprotect/RV226,LA226：匿名/COW/新开放范围 | [v6.12 mprotect](https://github.com/torvalds/linux/blob/v6.12/mm/mprotect.c) | NONE/R/RW 转换保留旧内容，私有写隔离，新开放匿名范围可读写 | sys_mprotect → validate_mprotect_mapping_capabilities → protect_with_reported_flags → 进程 VMA、PTE、slot、TLB gate | 正确 | 92 双架构 MM，RV 原私有 COW 程序及 arena；同输入 Linux；native 覆盖 zero/LazyFree/THP/失败与 pending/repair；限这些路径 |
| mprotect/RV226,LA226：拒绝/空洞与前缀提交 | [v6.12 mprotect](https://github.com/torvalds/linux/blob/v6.12/mm/mprotect.c) | 校验权限与对齐，跨空洞失败保留已提交前缀，错误次序有约定 | sys_mprotect → 范围逐段处理/能力门禁 → protect_with_reported_flags；进程 MM | 无法确认 | 原能力/coverage/事务 Native 保留；最终系统输入未完整直接对照空洞、参数拒绝和错误次序 |
| mprotect/RV226,LA226：文件写能力/封印 | [v6.12 mprotect](https://github.com/torvalds/linux/blob/v6.12/mm/mprotect.c) | 增写权限受 VM_MAYWRITE、文件能力与封印约束；权限拒绝须保持原状态与对应 errno | sys_mprotect → 单/多 VMA 能力检查 → memfd_check_write_seal_for_shared_file_backend → 原保护事务 | 部分正确 | 私有只读 FD 的 COW 程序通过；既有封印路径 EPERM 与 Linux 源码 EACCES 预期不完全一致，旧测试接受二者；另见 MOSS80.1，不据此宣称精确 errno 兼容 |
| brk/RV214,LA214 | [v6.12 brk](https://github.com/torvalds/linux/blob/v6.12/mm/mmap.c) | 精确字节 break，先检查字节限额，跨页还检查 VMA 页预算；失败返回旧 break | sys_brk → resize_heap_break → 进程 MM/rlimit、原 heap 映射与可选填充 | 部分正确 | 真实 brk 与 native 回滚/收缩/COW 证明保留；MOSS26.2：同输入 Starry77/77、Linux76/77，初始堆 VMA/VmData 与限额预算不同；Linux同时检查字节和页预算，未证明完整一致 |
| mremap/RV216,LA216 | [v6.12 mremap](https://github.com/torvalds/linux/blob/v6.12/mm/mremap.c) | 验证大小/flags/覆盖/目标；移动、扩缩与失败保持各自约定 | sys_mremap → source validation、mremap_move/with_extended_right → 进程 AddrSpace 事务 | 无法确认 | native 覆盖相关映射机制；本次最终系统程序没有逐入口直接 mremap 对照 |
| madvise/RV233,LA233：DONTNEED | [v6.12 madvise](https://github.com/torvalds/linux/blob/v6.12/mm/madvise.c) | 私有匿名丢弃后重新访问为零，父子/范围外内容保持独立 | sys_madvise → AddrSpace discard → CowBackend/slot 与原撤销 receipt | 正确 | 92 双架构 MM protect/discard/unmap 与原私有 COW 程序，同输入 Linux；限已验证私有匿名路径 |
| madvise/RV233,LA233：FREE | [v6.12 madvise](https://github.com/torvalds/linux/blob/v6.12/mm/madvise.c) | 延迟丢弃；重写后不能错误丢弃已重新使用内容 | sys_madvise → LazyFree 页面状态 → CowBackend 写缺页/保护 | 无法确认 | 253 native 保留 LazyFree 写保护断言；缺少此入口的最终直接 Linux 配对系统回归 |
| madvise/RV233,LA233：RANDOM | [v6.12 madvise](https://github.com/torvalds/linux/blob/v6.12/mm/madvise.c) | 设置随机访问提示，影响需求预读政策；不等同于 PTE 驻留保证 | sys_madvise → VMA advice；文件需求预读仍经 ReadAheadState::plan | 部分正确 | MOSS48.1：既有需求预读未消费 VMA advice，仍可读入邻页；新增冷预取实验已撤回，未声称修复 |
| madvise/RV233,LA233：大页/VMA advice | [v6.12 madvise](https://github.com/torvalds/linux/blob/v6.12/mm/madvise.c) | 更新范围内策略，受映射类型和参数门禁约束；大页是策略选择 | sys_madvise → with_huge_page_advice/with_advice_update → 进程 VMA snapshot | 无法确认 | 原 native 的 advice、旧根和聚合证明通过；缺少最终直接系统入口对照 |
| mincore/RV232,LA232 | [v6.12 mincore](https://github.com/torvalds/linux/blob/v6.12/mm/mincore.c) | 对齐/范围/输出地址校验；低位报告驻留快照，NONE 不等于非驻留 | sys_mincore → AddrSpace residency/cache probe → 锁外 vm_write_slice；进程 MM/共享页缓存 | 无法确认 | RV ELF 的未访问 BSS mincore 对照通过；预填充允许更早驻留，未完整验证全部范围、错误次序及双架构接口 |
| mlock/RV228,LA228 | [v6.12 mlock](https://github.com/torvalds/linux/blob/v6.12/mm/mlock.c) | 对齐并检查限额/能力，更新锁页策略并填充；填充失败与策略提交有顺序 | sys_mlock → sys_mlock2(flags=0) → lock_vma_range/with_lock_mode → populate_area；进程 MM/rlimit | 无法确认 | native 覆盖锁策略与聚合量；无本次最终直接系统对照 |
| mlock2/RV284,LA284 | [v6.12 mlock2](https://github.com/torvalds/linux/blob/v6.12/mm/mlock.c) | 拒绝未知 flags；ONFAULT 可延后填充，仍计入锁定政策 | sys_mlock2 → flags/limit → lock_vma_range → 进程 VMA lock mode | 无法确认 | 同一 VMA 机制通过 native；缺少 flags/errno/ONFAULT 系统入口对照 |
| munlock/RV229,LA229 | [v6.12 munlock](https://github.com/torvalds/linux/blob/v6.12/mm/mlock.c) | 清除范围内锁页策略，范围、对齐与原状态须满足约定 | sys_munlock → unlock_vma_range → with_lock_mode/邻接合并；进程 MM | 无法确认 | native 的 VMA 策略/旧根证明通过；无直接系统入口对照 |
| prctl/RV167,LA167：THP disable | [v6.12 prctl](https://github.com/torvalds/linux/blob/v6.12/kernel/sys.c) | 控制进程 THP 策略，不能把策略更新当成既有大页已拆分 | sys_prctl → 进程 MM policy → 后续匿名缺页/大页选择 | 无法确认 | 双架构 MM 使用关闭/未关闭 THP 两种模式并验证内容；不代表已验证完整 prctl 参数、继承和 errno |
| clone/RV220,LA220：分离 MM 的 fork 路径 | [v6.12 fork](https://github.com/torvalds/linux/blob/v6.12/kernel/fork.c) | 创建分离 MM 的子任务，私有页随后按写分离，父子内容保持独立 | sys_clone → CloneArgs::do_clone → AddrSpace::try_clone/PTE 所有者发布 → 子进程 MM | 正确 | 双架构 MM 的真实 fork 父子内容与 COW 隔离、253 native 的发布/失败证明；仅限该路径 |
| clone3/RV435,LA435 | [v6.12 clone3](https://github.com/torvalds/linux/blob/v6.12/kernel/fork.c) | 先解析结构/size/flags，再创建并发布任务，错误不能留下子身份 | sys_clone3 → CloneArgs::do_clone_in_cgroup → 任务/进程 MM | 无法确认 | 共用底层机制有 native 证明；本次没有 clone3 入口直接 Linux 配对 |
| execve/RV221：PT_INTERP 按需驻留 | [v6.12 ELF](https://github.com/torvalds/linux/blob/v6.12/fs/binfmt_elf.c) | 未访问的主程序/解释器 BSS 保持按需驻留，AT_ENTRY 与实际装载入口一致 | sys_execve → do_execve → load_user_app → ElfLoader::load/map_elf → 未安装进程 MM | 正确 | RV 同一 C/汇编解释器驻留回归旧实现四路径失败，Linux6.12.116/修复后四路径通过；限该已对照路径 |
| execve/RV221：动态重定位职责 | [v6.12 ELF](https://github.com/torvalds/linux/blob/v6.12/fs/binfmt_elf.c) | 带解释器映像由解释器处理用户动态重定位，内核维护装载契约 | sys_execve → map_elf(kernel_relocations=false)；未安装进程 MM | 无法确认 | 初版异常重定位输入未区分旧实现而被拒收；驻留红绿只证明预填充行为，不代替有效重定位回归 |
| execve/LA221：PT_INTERP | [v6.12 ELF](https://github.com/torvalds/linux/blob/v6.12/fs/binfmt_elf.c) | 主程序与解释器映射、辅助向量及失败发布遵循装载契约 | sys_execve → do_execve → ElfLoader::load/map_elf；进程 MM | 无法确认 | LA 实际工具链完整编译与 MM 通过；没有 LA 相同解释器输入的直接 Linux 配对 |
| execveat/RV281：PT_INTERP 按需驻留 | [v6.12 exec](https://github.com/torvalds/linux/blob/v6.12/fs/exec.c) 与 [ELF](https://github.com/torvalds/linux/blob/v6.12/fs/binfmt_elf.c) | 已验证 AT_FDCWD、flags=0 路径按需装载主程序和解释器，入口一致 | sys_execveat → resolve_at → do_execve → ElfLoader::load/map_elf；进程 MM | 正确 | 同一 RV 直接 execveat 解释器路径红绿/Linux 对照；仅限已验证路径，非全部 AT_* 能力认证 |
| execveat/RV281：动态重定位职责 | [v6.12 exec](https://github.com/torvalds/linux/blob/v6.12/fs/exec.c) 与 [ELF](https://github.com/torvalds/linux/blob/v6.12/fs/binfmt_elf.c) | 对象解析后由解释器处理动态重定位，失败发布顺序受约束 | sys_execveat → resolve_at/do_execve → map_elf；进程 MM | 无法确认 | 同一驻留回归已直接执行此入口；重定位职责缺少有效独立缺陷敏感度证明 |
| execveat/LA281：PT_INTERP | [v6.12 exec](https://github.com/torvalds/linux/blob/v6.12/fs/exec.c) 与 [ELF](https://github.com/torvalds/linux/blob/v6.12/fs/binfmt_elf.c) | dirfd/path/flags 决定对象，再进行解释器装载及原子映像替换 | sys_execveat → resolve_at/do_execve → map_elf；进程 MM | 无法确认 | 共用装载机制，缺少 LA 此入口直接系统回归 |
| execve/RV221,LA221：无解释器 PIE | [v6.12 ELF](https://github.com/torvalds/linux/blob/v6.12/fs/binfmt_elf.c) | 无解释器映像按其装载/自重定位约定启动，不能伪称已验证所有重定位类型 | sys_execve → map_elf(kernel_relocations=true)；保留原 RV 无解释器处理 | 无法确认 | 本次保持原路径；早期错误的重定位敏感度测试未获接受，不作完整兼容证明 |
| execveat/RV281,LA281：无解释器 PIE | [v6.12 ELF](https://github.com/torvalds/linux/blob/v6.12/fs/binfmt_elf.c) | 对象解析后仍须满足无解释器映像的全部装载条件 | sys_execveat → resolve_at/do_execve → 原 map_elf；进程 MM | 无法确认 | 没有针对该入口与全部静态 PIE 重定位的直接最终对照 |
| read/RV63,LA63 | [v6.12 read](https://github.com/torvalds/linux/blob/v6.12/fs/read_write.c) | 文件可读性、用户目标、部分读取/错误及文件位置各有约定；copyout 必须正确触发 COW | sys_read → FileLike::read → VmBytesMut → 用户内存解析/COW；进程 MM/文件 OFD | 无法确认 | 用户内存/COW native 与完整编译覆盖正常读；缺少全部此入口的直接错误/部分完成对照 |
| readv/RV65,LA65 | [v6.12 readv](https://github.com/torvalds/linux/blob/v6.12/fs/read_write.c) | iovec 导入与聚合长度校验，按段复制并保留部分完成 | sys_readv → IoVectorBuf → FileLike::read → VmBytesMut/进程 MM | 无法确认 | 共用复制机制已验证，未逐入口验证 iovec/错误/部分完成 |
| pread64/RV67,LA67 | [v6.12 pread64](https://github.com/torvalds/linux/blob/v6.12/fs/read_write.c) | 先拒绝负偏移，再检查 FD/可定位性；不更新共享文件位置，copyout 正确 | sys_pread64 → file_or_espipe/read_at → VmBytesMut；OFD/进程 MM | 无法确认 | 缓存读与用户内存机制有证明，未完成该入口直接 Linux 对照 |
| write/RV64,LA64 | [v6.12 write](https://github.com/torvalds/linux/blob/v6.12/fs/read_write.c) | 写能力、用户源、长度/封印、部分完成和文件位置须按约定处理 | sys_write → access/length/seal → FileLike::write/VmBytes；OFD/进程 MM | 无法确认 | 完整编译与内存机制正常通过，不替代该入口全部拒绝与部分完成证明 |
| writev/RV66,LA66 | [v6.12 writev](https://github.com/torvalds/linux/blob/v6.12/fs/read_write.c) | 校验向量/总长，错误次序及按段部分完成须一致 | sys_writev → IoVectorBuf/长度校验 → FileLike::write/VmBytes | 无法确认 | 缺少该入口独立直接对照，不从底层 COW 通过推定全部 ABI |
| pwrite64/RV68,LA68 | [v6.12 pwrite64](https://github.com/torvalds/linux/blob/v6.12/fs/read_write.c) | 拒绝负偏移；封印与定位写规则生效，不更新共享文件位置 | sys_pwrite64 → Memfd 检查或文件 write_at → 用户内存；OFD/MM | 无法确认 | 同上；不将普通完整编译当作该入口的封印/错误认证 |
| close/RV57,LA57 | [v6.12 close](https://github.com/torvalds/linux/blob/v6.12/fs/open.c) 与 [locks](https://github.com/torvalds/linux/blob/v6.12/fs/locks.c) | 取下 FD；释放进程 POSIX 锁；最后 OFD 引用消失才释放 flock | sys_close → release_locks_on_close → POSIX/flock StatePin；进程 FD 表/OFD | 无法确认 | 最终 close-flock-scan 关闭，保留原扫描/释放体；早期锁生命周期 Starry3/3、Linux2/3有环境缺口，非完整认证 |
| close_range/RV436,LA436 | [v6.12 close_range](https://github.com/torvalds/linux/blob/v6.12/fs/file.c) | flags/range、unshare 或 CLOEXEC 与实际关闭必须区分；实际关闭才释放相应锁 | sys_close_range → FD 表处理 → release_locks_on_close；进程/OFD | 无法确认 | 实验政策最终关闭；没有最终完整 flags/跨进程直接对照 |
| dup3/RV24,LA24 | [v6.12 dup3](https://github.com/torvalds/linux/blob/v6.12/fs/file.c) | 拒绝同 FD/非法 flags；替换目标 FD 时正确关闭，源 OFD 共享延续 | sys_dup3 → FD 表替换 → 被替换 FD 的原关闭锁清理 | 无法确认 | 锁生命周期旧程序保留；Linux 某程序在挂载别名准备失败，不能视为 dup3 语义证明 |
| fcntl/RV25,LA25：锁/FD 生命周期 | [v6.12 fcntl](https://github.com/torvalds/linux/blob/v6.12/fs/fcntl.c) 与 [locks](https://github.com/torvalds/linux/blob/v6.12/fs/locks.c) | FD 标志与 POSIX/OFD 锁所有者不同；关闭、dup、exec 释放按各自域处理 | sys_fcntl → FD flags/锁入口 → 进程锁与 OFD 状态 | 无法确认 | 原锁程序与 native 不覆盖全部命令；最终扫描政策关闭，不能推断全部 fcntl 兼容 |
| fcntl/RV25,LA25：F_SEAL_WRITE | [v6.12 memfd](https://github.com/torvalds/linux/blob/v6.12/mm/memfd.c) | 已有可写能力的共享映射约束写封印，不能只数当前 WRITE 权限 | sys_fcntl → memfd seal → memfd_from_shared_writable_area；inode/MM | 部分正确 | MOSS80.1：相同原程序 Linux1/2、Starry2/2；只读 MAP_SHARED 后加封印结果不同；旧框架未保留准确 errno，不能声称观察到 EBUSY |
| flock/RV32,LA32 | [v6.12 flock](https://github.com/torvalds/linux/blob/v6.12/fs/locks.c) | SH/EX/UN 与非阻塞规则，所有者为 OFD；dup/fork 后最后引用释放 | sys_flock → flock 状态/等待 → 原 close/exec 清理；OFD/inode | 无法确认 | 相关生命周期程序有局部证明；缺完整命令、等待/唤醒与交错直接对照 |
| execve/RV221,LA221：关闭 FD | [v6.12 exec](https://github.com/torvalds/linux/blob/v6.12/fs/exec.c) | 只关闭 CLOEXEC 描述符，锁释放须匹配进程与 OFD 域 | do_execve → FD close-on-exec → release_locks_on_close/原 flock 释放体 | 无法确认 | 旧 flock-cloexec 程序保留；不把装载回归代替 FD/锁全部语义证明 |
| execveat/RV281,LA281：关闭 FD | [v6.12 exec](https://github.com/torvalds/linux/blob/v6.12/fs/exec.c) | 对象解析与执行成功后沿 CLOEXEC 清理，失败不能提前丢 FD | sys_execveat → do_execve → close-on-exec → 原关闭清理 | 无法确认 | 共用清理体有局部证明；缺该入口完整失败/锁生命周期直接对照 |
| exit/RV93,LA93 | [v6.12 exit](https://github.com/torvalds/linux/blob/v6.12/kernel/exit.c) | 退出当前线程，资源随共享所有者最后引用释放，不能误结束仍存活线程组 | sys_exit → do_exit(false) → 线程/进程 MM、FD 引用与关闭清理 | 无法确认 | 真实多进程编译/COW 子进程退出通过；无完整线程组、共享 FD 与锁直接对照 |
| exit_group/RV94,LA94 | [v6.12 exit](https://github.com/torvalds/linux/blob/v6.12/kernel/exit.c) | 整组终止，唤醒/清理及最后共享引用释放须有序 | sys_exit_group → do_exit(true) → 线程组停止/MM、FD/原锁释放 | 无法确认 | 同属共享生命周期风险；正常工作负载退出不等于完整并发语义证明 |

### 4.2 保留的差异

MOSS26.2对应 `sys_brk/resize_heap_break`：Linux同时有字节限额及跨页VMA预算，初始堆VMA/VmData与限额输入不完全一致；同输入Starry77/77、Linux76/77，不能据此宣称完整RLIMIT_DATA一致。

MOSS48.1对应既有 `ReadAheadState::plan` 未消费VMA advice，`MADV_RANDOM` 后仍可能需求预读邻页。MOSS80.1对应 `memfd_from_shared_writable_area` 按当前WRITE计数，未覆盖Linux按共享映射写能力拒绝封印的情况；旧框架没有保留该输入的准确errno。封印mprotect的EPERM与Linux源码EACCES预期也保留差异，原测试同时接受两者，未将其通过写成精确errno证明。
