# RV64 Svvptc 支持与性能验证

本次将 [TLB 调查](RV64-TLB-20261129.md) 中的新 PTE 失效候选落实为运行期能力。目标是在全部启动处理器明确声明 Svvptc 时省略缺页收尾的预防性失效，能力缺失或描述不完整时保留原路径，并通过相同冻结内核的扩展开关对照测量收益。最终实现使用固件声明的全 hart 能力交集；同一冻结内核的三轮成功样本中，Svvptc 将完整编译中位数从 719.22 秒降至 671.73 秒，减少 6.60%。一次关闭模式编译 SIGBUS 另行保留，成功样本统计不表示整体稳定性已经闭环。

## 1. 语义范围

[官方 Svvptc 1.0 规范](https://github.com/riscv/riscv-svvptc/blob/d1f4c3265b412d055fac9865335e0f6be81d4a50/svvptc.adoc) 保证无效 PTE 变为有效后，在有界时间内对后续隐式页表访问可见。它不保证所有 PTE 修改都可以免失效，也不承诺立即可见；允许偶发的额外缺页。

### 1.1 缺页收尾

新增的 `ax_cpu::mmu::update_mmu_cache_new_mapping` 只接受经映射协议确认的无效到有效用户 PTE，并允许额外的可恢复缺页。其 RV64 后端在能力有效时只保留编译器内存屏障。`MmPin::resolve_page_fault_plan_with` 仅在保存的 `NotMapped` 前像通过 apply 阶段重新校验且处理成功后调用；`prepare_read_batch` 筛选相同前像，`apply_read_batch` 逐项重验，`finish_read_batch` 在安装成功后调用。已有 `update_mmu_cache` 保留严格行为；同步地址空间路径、有效 PTE、COW、权限收紧、解除映射、远程 shootdown、epoch 与旧帧退休仍由原协议负责。

额外缺页仍由 `task/user.rs::handle_user_page_fault` 的原有 `Handled/Retry` 重试路径处理；内核访问用户页则经过 `mm/access.rs::handle_page_fault` 的 faultable scope。若前像已经有效，普通缺页继续使用严格更新；未修改权限判断、SIGSEGV/SIGBUS 分类或失败结果。apply 前重新检查 `vm_epoch`、VMA 与 PTE 前像，过期计划仍取消并重试，不能用历史缺失快照绕过当前有效映射的失效。

[Linux v6.12.116 的 update_mmu_cache_range](https://github.com/gregkh/linux/blob/v6.12.116/arch/riscv/include/asm/pgtable.h) 是行为对照。当前通用 `map_page` 的逐叶刷新不在本次省略范围：其消费者也包含内核映射，不能把有界可见性等同于内核立即访问不会缺页。

### 1.2 架构分层

共同层只归一化页地址并选择后端；硬件能力位与指令仍属于 RV64。当前消费者是普通缺页及可选只读批量缺页，不需要新增 trait 或动态分派。

| 架构 | 新 PTE 后端 | 保留的差异 | 验证 |
| --- | --- | --- | --- |
| RV64 | `asm::update_mmu_cache_new_mapping` | 全 hart Svvptc 时编译器屏障，否则原 SFENCE | 目标 Clippy、QEMU 开关、原生编译 |
| LA64 | 原 `asm::update_mmu_cache` | 原 INVTLB | 目标 Clippy |
| AArch64 | 原 `asm::update_mmu_cache` | 原空操作 | 目标 Clippy |
| x86_64 | 原 `asm::update_mmu_cache` | 原空操作 | 目标 Clippy |

`cfg_select!` 在 `ax_cpu::mmu` 模块入口选择唯一后端，调用方不知道目标架构。没有抽象寄存器、启动拓扑或其他缓存能力，复用在这一层停止。

### 1.3 风险与替代方案

该变更属于内存管理与启动能力交接的高风险功能，设计及安全证明需要在合入前由领域审查人确认。当前任务先实现可审查补丁并完成验证，不执行合并或发布。

不实现会保留已观察到的数百万次预防性失效；固定按 QEMU 型号跳过不符合真实能力识别要求；新增外部 Rust 依赖不能替代固件发现与缺页重试契约。采用既有 `someboot` FDT 和 CPU 选择边界、`ax_cpu::mmu` 本地指令边界，避免另一套拓扑或通用扩展登记表。用户提供的仓库是官方规范，并非 Rust 实现；本补丁参考其语义与 Linux 先例，复用现有 Rust 依赖，没有新增外部 crate。

## 2. 能力发现

运行期策略只依赖一个架构所有的能力位。启动层负责证明能力，CPU 层负责消费；热路径不解析设备树、不分配、不取得拓扑锁。

### 2.1 固件与处理器集合

`someboot` 复用 `CpuIdIter` 选定的 FDT 来源与硬件线程集合，逐硬件 ID 精确匹配可用 CPU 节点。仅当集合非空、每个 ID 都有唯一可用节点，并且每个节点都明确声明 Svvptc 时启用。ACPI 来源、缺失节点、歧义、缺失属性及畸形内容均保留保守路径。

优先使用标准 `riscv,isa-extensions` 字符串列表；只有该属性不存在时才读取旧 `riscv,isa`。扩展按完整名称匹配，不接受子串；旧格式仅接受明确支持的 Svvptc 1.0 名称与版本表达。

### 2.2 发布与回滚

能力在最终高地址初始化 CPU 元数据时、次处理器释放之前发布。`ax_cpu` 中的原子标量初始为 false；启用入口的安全契约要求当前和之后可能执行本内核的全部处理器支持该扩展。单个位不承载其他数据发布，既有启动元数据仍使用原有发布协议。全局交集使任务迁移不改变能力判断。

能力发现失败不破坏启动；不开启优化即可保持原有失效。QEMU 使用 `svvptc=off` 可以验证同一内核的回退。回滚补丁不涉及磁盘格式或持久状态。

## 3. 验证安排

验证按独立风险分层，不用解析测试替代真实页表行为。正式计时与指令计数分离，所有原始失败保留。

### 3.1 正确性

FDT 单元测试覆盖完整处理器集合、混合能力、缺失与歧义、标准属性优先级、精确名称及畸形字符串。先证明缺失能力实现不能通过正向判定，再验证实现后的结果。通过项目 `cargo xtask test --since` 运行实际选中的 `someboot` 测试。

RV64 CPU 页表用例验证描述符和查询契约；Starry 内存转换用例及完整编译才提供真实用户访问、COW 隔离、权限变化、解除映射与地址复用的运行证据。用扩展开启和关闭的运行条件覆盖优化及回退；`cargo fmt` 和受影响软件包的 `cargo xtask clippy --package` 完成代码检查。新能力路径另以启动输出和独立指令计数确认，不只检查最终构建成功。

### 3.2 性能

使用官方 QEMU 10.0.2、官方未修改磁盘、12 vCPU、8 GiB 及前次相同 NUMA 节点和独立物理核心。十二核属于与 LA64 对齐的诊断条件，不替代 RV64 官方八核成绩。冻结当前未修改控制内核和最终候选；同候选的 `svvptc=off/on` 仅改变扩展描述，至少三轮串行完整编译并报告中位数与范围。

Linux RV64 与 Venuos LA64 的冻结输入及既有三轮结果作为差距参照；报告明确区分同批对照和历史参照，必要时补充当前控制样本。不从 Linux 的单轮 90.91 秒直接推算 Venuos 收益。

## 4. 正确性验证结果

最终 Rust 实现位于本地提交 `14181b7`。后续报告和测量驱动不改变内核 Rust 源码；冻结产物记录该提交及相对它为空的 Rust 补丁。启动能力声明与回退由真实 QEMU 参数及启动输出交叉核对。

### 4.1 静态、宿主与系统验证

解析正向断言先在恒定 false 的占位实现上失败，恢复真实解析后通过。最终使用 `cargo xtask test --since 534d5c7`，选择器明确识别 `ax-cpu`、`someboot`、`starry-kernel` 并展开 21 个允许的标准库测试软件包，全部通过。`cargo xtask clippy --package ax-cpu --package someboot --package starry-kernel` 的 220 项目标与功能检查全部通过，0 失败、0 跳过；Rust 改动已经运行 `cargo fmt`。

真实运行覆盖 CPU 描述符契约与用户内存路径，不能相互替代。测试原始记录位于归档的 [checks 目录](results/svvptc-20261129/checks/)。

| 入口与配置 | 已取得的结果 | 原始记录 |
| --- | --- | --- |
| `cargo xtask arceos test qemu --arch riscv64 --test-group cpu --test-case paging` | `CPU_PAGING_OK`，1/1 | [CPU 页表](results/svvptc-20261129/checks/cpu-paging-final-on.log.gz) |
| `cargo xtask starry test qemu --arch riscv64 -c qemu/system/mm-transition-safety` | 1/1，全部 C 断言通过 | [默认内存转换](results/svvptc-20261129/checks/mm-transition-default-final-on.log.gz) |
| 竞赛配置、相同 `--fixed-elf`，`svvptc=off` | 回退日志及 `SVVPTC_MM_PASS` | [关闭内存转换](results/svvptc-20261129/checks/mm-transition-competition-off.log.gz) |
| 竞赛配置、相同 `--fixed-elf`，`svvptc=on` | 启用日志及 `SVVPTC_MM_PASS` | [开启内存转换](results/svvptc-20261129/checks/mm-transition-competition-on.log.gz) |
| `test-private-cache-backing` 默认关闭条件 | 1/1，`PRIVATE_CACHE_BACKING_PASSED` | [默认文件缓存](results/svvptc-20261129/checks/private-cache-default-off.log.gz) |
| 相同冻结竞赛内核，文件缓存用例 `off/on` | 两种条件均为 `SVVPTC_FILE_PASS` | [关闭](results/svvptc-20261129/checks/private-cache-competition-off.log.gz) / [开启](results/svvptc-20261129/checks/private-cache-competition-on.log.gz) |

竞赛配置通过项目的 `cargo xtask starry test qemu --build-config ... --qemu-config ... --rootfs ... --fixed-elf ...` 外部用例入口执行，复用已准备的原 `starry-run-system-tests` 与原 C 程序，保留命名空间隔离、清理和退出状态判定。冻结 ELF 的加载段与重建产物一致，并在运行后检查文件未变；此组使用 4 vCPU、512 MiB，正式编译测量另用 12 vCPU、8 GiB。

RV64 的缺失前像有硬件位依据：`page-table-generic::translate_recursive_with_level` 对 `present() == false` 返回 `NotMapped`，`Rv64Pte::present` 直接检查 `DescriptorFlags::V`。保留的非 present 软件叶也有 `V=0`；已经有效但权限不足的描述符不会因此变成新映射。`page_fault_plan_is_current` 在 apply 阶段再次检查该前像和 epoch。

### 4.2 系统调用兼容性对照

本表只评价本改动涉及的新 PTE 可见性及已有内存转换协议，不宣称覆盖各系统调用的完整参数与 flag 空间。全部编号为 RV64；其他架构的后端保持原行为，已通过目标静态检查。用户缺页公共后缀为 `handle_user_page_fault → MmPin::handle_page_fault_result → resolve_page_fault_plan_with`；内核用户复制公共后缀为 `mm/access.rs::handle_page_fault → MmPin::handle_page_fault`，最终进入相同缺页事务。映射、epoch 与帧生命周期属于进程持有的 MM，`CLONE_VM` 线程共享该 MM，能力位仅由启动层全局发布一次。

| 系统调用/编号 | Linux 基准与稳定链接 | Linux 可观察语义 | StarryOS 入口与调用链 | 实现结论 | 测试与证据 |
| --- | --- | --- | --- | --- | --- |
| `mmap/222`，匿名、私有文件及 `MAP_FIXED` | [v6.12.116 mmap.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/mmap.c)、[memory.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/memory.c) | 按需映射可访问，固定替换移除旧占用；新 PTE 允许内部重试 | `sys_mmap → try_append_anonymous_mapping / map_with_permissions_publication → 用户缺页公共后缀`，所有者为 MM | 无法确认 | 定向开、关回归通过；完整编译的一次关闭模式出现未定位 SIGBUS，文件缺页稳定性尚未闭环 |
| `mprotect/226`，读写权限转换 | [v6.12.116 mprotect.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/mprotect.c) | 收紧写权限对其他 CPU 生效，恢复后可写 | `sys_mprotect → protect_with_reported_flags → MM 原失效与确认协议` | 正确 | 跨 CPU 保护、阻塞 read 唤醒及恢复写入断言在开、关条件均通过 |
| `munmap/215` | [v6.12.116 mmap.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/mmap.c) | 解除映射并隔离旧翻译，地址复用不继承旧映射状态 | `sys_munmap → AddrSpace::unmap → MM 失效、确认及帧退休`；后续新访问进入用户缺页公共后缀 | 正确 | 开、关条件的解除、子页解除与地址复用断言通过 |
| `madvise/233`，私有匿名 `MADV_DONTNEED` | [v6.12.116 madvise.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/madvise.c) | 丢弃后重新访问得到零页内容，保持父进程隔离 | `sys_madvise → discard_range → 原失效与帧协议 → 用户缺页公共后缀` | 正确 | 开、关条件，THP 启用及禁用两组 discard/refault 断言通过 |
| `clone/220`，不含 `CLONE_VM` | [v6.12.116 fork.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/fork.c)、[memory.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/memory.c) | 私有页 COW，子进程写入不修改父进程内容 | `sys_clone → CloneArgs::do_clone → AddrSpace::try_clone`；子进程 MM 的有效 PTE 替换仍走严格更新及原确认协议 | 正确 | 两个 CPU 上的 COW kernel-copy、父页逐字节隔离检查均在开、关条件通过 |
| `clone/220`，`CLONE_VM + CLONE_THREAD` | [v6.12.116 fork.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/fork.c) | 线程共享 MM，保护变化对共享者可见 | `sys_clone → CloneArgs::do_clone → old_proc_data.clone`；线程共享 MM 与缺页事务 | 正确 | 真实 pthread、远端 CPU、保护与阻塞/唤醒竞争检查在开、关条件通过 |
| `mremap/216`，`MREMAP_MAYMOVE + MREMAP_FIXED` | [v6.12.116 mremap.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/mremap.c) | 移动保留文件偏移、私有内容与不可访问页所有权，缺失页首次访问读取正确位置 | `sys_mremap → mremap_move → AddrSpace::mremap_move_from_source`；缺失目标进入用户缺页公共后缀 | 正确 | 开、关竞赛内核的 `test-private-cache-backing` 移动驻留/缺失/不可访问页断言均通过 |
| `read/63`，管道复制到用户页 | [v6.12.116 pipe.c](https://github.com/gregkh/linux/blob/v6.12.116/fs/pipe.c) | 写入受保护用户页时返回 `EFAULT`；合法 COW 目标得到正确数据 | `sys_read → VmBytesMut → 内核用户复制公共后缀`，线程 faultable scope 选择其进程 MM | 正确 | 开、关条件均拒绝保护后的目标，并通过 513 字节 COW 数据与父页隔离检查 |
| `write/64`，管道读取合法用户页 | [v6.12.116 pipe.c](https://github.com/gregkh/linux/blob/v6.12.116/fs/pipe.c) | 成功传递用户数据，返回写入字节数 | `sys_write → VmBytes → 内核用户复制公共后缀`，数据来自调用线程的 MM | 正确 | 开、关条件均验证返回 513 字节且子进程接收内容完全一致 |

本次没有修改这些入口的参数检查、错误码或权限规则。表中“正确”限定于所列可观察行为和直接回归；未进行整个 Linux ABI 的重新认证，也未在实体 Svvptc 板卡上验证负条目缓存的有界时间行为。当前 QEMU 不缓存无效页表项，其通过不能替代这一硬件行为的验证。

### 4.3 完整编译中的未解决 SIGBUS

首次测量序列的第四次尝试（`svvptc=off`、第二个关闭样本）中，`rustc` 编译 `ax-std` 时在 `VA 0x246a6c4e` 触发 READ 用户缺页并收到 SIGBUS。该次没有成功的编译记录，官方判题将编译判为失败；尽管原脚本最后返回 0，本实验驱动仍拒收。原始目录 `logs/svvptc-support-20261129/timing/off-2/` 保留完整日志、输入、核心绑定与失败结果，不将其算入成功样本。

优化前的冻结控制内核随后完成一轮附带 GDB 观察的诊断编译，未复现 SIGBUS。调试器从旧 ELF 读取异常入口，并逐字节核对运行时指令，确认 load bias 为 0；此轮诊断耗时不用于性能统计。这个单次未复现不能证明故障与改动无关，也不能证明它已消失。

进一步复用了 `test-private-cache-backing`，在默认关闭条件、相同冻结竞赛内核的开/关条件下全部通过；它覆盖私有文件 COW、移动缺失与驻留页、不可访问页、truncate/regrow 和部分 EOF 页。当前仍未定位完整编译中 SIGBUS 的根因，不能用这些定向通过替代稳定性结论。后续计时从新目录 `timing-continuation/` 按原计划继续，驱动及冻结内核保持不变，并单独记录失败尝试。

## 5. 原生编译收益

正式计时只比较同一冻结候选，改变 QEMU 的 `svvptc=off/on`；每轮都核对能力输出、内核与磁盘摘要、核心绑定及官方 judge。没有插件、GDB 或并发测试。七次原生尝试的命令和输入清单经路径与扩展值归一化后逐项相同，审计包含失败样本。统计条件为完整编译成功，失败次数另列；[机器可读汇总](results/svvptc-20261129/summary.json) 与 [开关输入审计](results/svvptc-20261129/checks/treatment-audit.json) 保留完整数字。

### 5.1 同内核扩展开关

六个有效样本按 `off/on、on/off、off/on` 顺序串行执行。原第四次尝试失败后保留原目录，在新的 continuation 目录从缺失样本继续，既不覆盖失败，也不重跑已成功的前三个样本。

| 条件 | 三轮成功耗时 / 秒 | 中位数 / 秒 | 范围 / 秒 | 原生尝试 |
| --- | --- | --- | --- | --- |
| Svvptc 关闭 | 719.20、719.22、719.53 | 719.22 | 719.20–719.53 | 3 成功、1 SIGBUS |
| Svvptc 开启 | 667.74、672.86、671.73 | 671.73 | 667.74–672.86 | 3 成功、0 失败 |

中位数减少 **47.49 秒，即 6.60%**，相当于 **1.071×** 加速。关闭模式的 719.22 秒与此前 Sstc 生产配置的 718.79 秒接近（相差 0.06%）；优化收益仍以本轮同内核开关比较为准。同轮差值依次为 51.46、46.36、47.80 秒，三轮方向一致；不根据这七次原生尝试估计故障概率，也不把重新测量当作 SIGBUS 修复。用户确认本轮先完成 Svvptc 测量，SIGBUS 单独记录。

### 5.2 归一化差距

历史参照明确选择十二核条目：Linux RV64 取前次 RV12 对照的三轮结果，Venuos LA64 取前次双架构对照的三轮结果。原双架构汇总中的 RV64 八核结果不用于此处差距；历史来源及摘要保存在 `results/svvptc-20261129/historical-reference.json`。

补充的本轮 Linux RV64 样本为 **560.22 秒**，也是官方原磁盘、12 vCPU、8 GiB、同 QEMU 与同物理核绑定，显式开启 Svvptc；它在六个成功 Venuos 样本之后串行运行，不是三轮中位数。

| 参照 | 样本性质 | 参照耗时 / 秒 | 优化后多耗时 / 秒 | 优化后慢 |
| --- | --- | --- | --- | --- |
| Linux RV64，本轮 | 1 次 | 560.22 | 111.51 | 19.90% |
| Linux RV64，历史 | 3 次中位数，范围 562.86–568.26 | 567.32 | 104.41 | 18.40% |
| Venuos LA64，历史 | 3 次中位数，范围 565.11–577.27 | 574.00 | 97.73 | 17.03% |

扩展策略消除了相对历史 Linux 原差额的约 31.3%，但尚有百秒量级的差距。这些比例只描述各参照的墙钟差额，不能把余量全部归于 SFENCE，也不能将指令数量直接换算成固定秒数。

## 6. 失效指令与剩余路径

[独立诊断脚本](results/svvptc-20261129/drivers/diagnostic-guest-script.sh) 在官方 T0/T1 附近执行显式标记，插件只统计高地址内核指令，不含用户态和 OpenSBI。[源码归属与计数](results/svvptc-20261129/analysis/count-site-analysis.json) 保存每个位置及内联栈。它复用已经过精确次数校准的计数器；所有位置的每 CPU 与返回地址计数均守恒，开始和结束标记闭合。诊断耗时不进入第 5 节。

### 6.1 新 PTE 路径验证

使用同一个候选 ELF 的短内存转换回归验证开关差异。GNU Binutils 2.46 `addr2line` 的内联栈将三个 SFENCE 位置关联到 `update_mmu_cache_new_mapping`；新旧计数中的全部 41 个指令位置均逐字匹配冻结 ELF 的可执行加载段，避免把旧 ELF 地址误配到新源码。

| 新映射收尾位置 | 关闭短回归 | 开启短回归 | 开启完整编译 |
| --- | --- | --- | --- |
| 普通缺页，`0xffffffff808ef4a4` | 5,786 | 0 | 0 |
| 邻页退回单页，`0xffffffff808f0562` | 15 | 0 | 0 |
| `finish_read_batch`，`0xffffffff808f6c84` | 154 | 0 | 0 |

短回归 SFENCE 总量从 31,711 变为 25,726，减少 5,985；三个目标位置合计减少 5,955，其余差异来自调度等执行路径变化，不能全算为目标位置的直接删除。新的运行期分支确实阻止这些位置执行 SFENCE；有效 PTE 等原严格路径仍执行失效。

完整诊断附带了仅观察致命异常的 GDB。首次连接所选 hart 无法读取内核虚拟地址，原错误日志保留；第二次连接选择映射可读的 hart，运行时 32 字节指令与同 ELF 完全相同，load bias 为 0，最终编译成功且调试器正常退出，没有捕获到 SIGBUS。该观察器从未用于原生计时，未复现也不关闭第 4.3 节的问题。

### 6.2 完整编译余量

开启扩展后，完整编译仍执行 **6,210,890 次内核 SFENCE**，其中地址形式 6,171,069 次、全地址形式 23,219 次、ASID 全地址形式 16,602 次。类别按指令操作数编码划分，不推断运行时寄存器值或 TLB miss。`map_range_recursive` 是剩余最大来源。

| 剩余位置或物理函数 | SFENCE 次数 | 含义 |
| --- | --- | --- |
| `Frame::map_range_recursive` | 5,006,276 | 新叶逐项刷新，占总量 80.60%；含基本页 5,006,117 和大页 159 |
| `flush_tlb_range_thunk` | 452,456 | 本地/远端范围刷新执行端，含 12,451 次全地址形式 |
| `flush_tlb_range_on_cpus_with` | 245,926 | 范围失效协议，含 8,903 次全地址形式 |
| `AddrSpace::apply_protection_unpublished` | 201,378 | 保护变更，保留原义务 |
| `AddrSpace::apply_prepared_page_fault` 内联闭包 | 120,991 | apply 内部既有映射处理 |
| 普通缺页的严格 `update_mmu_cache` | 90,512 | 前像非缺失等路径，源码位于 `lifecycle.rs:1227` |
| `AddrSpace::try_clone` | 74,884 | 原复制与写保护路径 |

表中是已执行 SFENCE 的物理函数归属，不是完整逻辑调用栈，也不把返回地址当作完整调用链；未列小项仍计入总数。另计 SATP 读 36,477、写指令 17,183，FENCE.I 为 2,772,688。与前次关闭扩展的旧内核诊断总量 10,414,016 相比，本次总量低约 40.36%；该比较使用不同冻结内核和独立执行，只作为历史总量参照，同内核因果证明仍以第 6.1 节为准。

这说明当前补丁已经消除新缺页收尾的目标指令，但没有覆盖通用新叶映射。下一步应先区分用户可恢复缺页与内核立即访问的映射发布契约，再验证未激活子页表的批量构建；不能直接在通用 `map_page` 中按扩展跳过所有刷新，也不能把剩余 501 万次全部视为可删除。Linux 的先前 34,777 次只是内核直接执行计数，远程失效可能进入本探针未覆盖的 OpenSBI，不能称为全系统失效差距。

## 7. 冻结输入与复现

原始磁盘、内核和 QEMU 在每轮前后核对摘要；成功与失败都保留证据。源码版本是 `14181b70ae3b5fadde77f3879b9fd81fff9045ea`，正式计时未应用额外 Rust 补丁。

### 7.1 输入摘要

冻结 ELF 及其符号、二进制、initramfs 仍保留在本地 `logs/svvptc-support-20261129/candidate/`。归档保存输入清单和摘要，不把大型内核或磁盘复制进 Git。

| 输入 | SHA-256 |
| --- | --- |
| 候选 ELF | `c62ef45bbe9e4bddb01079a93368cf7fb021dae12cfac02d06aa303a79e2c42e` |
| 候选 BIN | `a7815fe18d259008386b37a0c5a1bf6faa3e96fd54dcafb616b364df085ea480` |
| 官方 QEMU 10.0.2 | `fd06fc48621ee070a0ab32425c636616a3da7e5e2c875012f3b02ab57a694704` |
| 官方 RV64 原磁盘 | `d74e436522f5946ca17280a7a25f17dbb6604b71fe675bb8a021ce8e849b334c` |

固定的 vCPU 宿主核为 NUMA 节点 1 的 `90,92,…,112`，模拟器线程使用 `114,116`，同时保留 SMT 配对线程；没有强制绑定宿主内存 NUMA 策略。冷盘检查针对每轮私有副本；原官方磁盘与脚本没有加入诊断标记。冻结清单的 `source_worktree.dirty=false` 只表示 Rust 生产补丁为空，当时文档与测量脚本仍有工作区变化，不能据此称整个 Git 工作区干净。

### 7.2 执行入口

内核构建和功能测试均使用项目任务工具。正式计时驱动复用已有冷盘、QEMU 物理核分配与官方 judge；`--reference` 仅取 LA64 的十二核宿主绑定，不从其中 RV64 八核数据计算差距。

```sh
. venuos/env.sh
DWARF=1 BACKTRACE=1 cargo xtask starry build \
  --config venuos/configs/build-riscv64-qemu-mprotect-fresh-pte.toml
python3 venuos/scripts/svvptc-experiment.py \
  --source venuos/logs/svvptc-support-20261129/candidate \
  --output /path/to/new-empty-svvptc-run \
  --reference venuos/results/buildstorm-linux-20261127.json
```

复测前需按已记录入口冻结构建产物并校验清单，不能只替换 `starryos.bin` 而保留旧 initramfs 或符号包。测量计划、原始日志、检查结果、计数器校准及源码归属集中归档；[sha256.json](results/svvptc-20261129/sha256.json) 核对归档文件，原始日志、judge 输出、工作区快照和符号索引用 gzip 无损压缩保存；[compression-index.json](results/svvptc-20261129/compression-index.json) 记录解压后摘要。诊断驱动保留当时的本地绝对路径，跨工作区复用时应先调整路径并生成新的输入清单，不能冒用原清单的哈希。
