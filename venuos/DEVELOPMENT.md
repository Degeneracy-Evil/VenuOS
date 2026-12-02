# Venuos 开发规范

本文件约束 Venuos（TGOSKits / StarryOS 竞赛分支）的开发方式。目标是让竞赛工作既能快速推进，
又能在上游 `rcore-os/tgoskits` 演进时低成本跟进，必要时把修复原样送回上游。

## 1. 基本原则

1. **默认新增，尽量不改。** 新能力优先放在新目录、新 crate、新配置里，不改上游文件。
2. **必须改的地方，只改接缝。** Rust 的模块树、feature 图和系统调用分发表是编译期静态的，
   少数位置必然要改；这些改动要压到一行到几行，并且单独成提交。
3. **修复要可回馈。** 改既有函数体的缺陷修复必须是最小 hunk + 回归测试 + 自包含提交，
   以便将来直接 cherry-pick 回上游。
4. **一切可machine检查。** 改动范围写入台账，由脚本校验，不靠记忆。

## 2. 目录分层

| 位置 | 内容 | 是否改上游 |
| --- | --- | --- |
| `venuos/` | 竞赛侧一切自有资产：文档、构建/运行配置、脚本、官方测例副本、新驱动 crate | 否（纯新增） |
| `test-suit/starryos/**` | 新增测试用例目录 | 只新增目录，不改现有用例 |
| `os/StarryOS/kernel/src/**` | 必须改的内核缺陷修复 | 是（`fix` 类） |
| `drivers/**`、`components/**` | 新驱动/组件 crate | 新增目录 + 注册接缝 |
| 根 `Cargo.toml`、各 `Cargo.toml` | feature / 依赖 / workspace 成员 | 是（`seam` 类） |

新驱动默认做成独立 crate（例如 `venuos/drivers/virtio-blk-pci`），因为本仓库驱动框架
`rdrive` 用 `.driver.register` 链接段自注册（`drivers/ax-driver/src/lib.rs` 的
`model_register!`），不需要中央 dispatch 表。

## 3. 提交分类

| 前缀 | 用途 | 是否涉及上游文件 |
| --- | --- | --- |
| `feat(venuos/...):` | 新增自有目录、脚本、配置、文档 | 否 |
| `seam(<crate>):` | 注册接缝：workspace 成员、feature 开关、`mod` 声明、match 分支 | 是，每处 1~N 行 |
| `fix(<crate>):` | 必须改既有函数体的修复，必须带回归测试 | 是 |
| `test(<crate>):` | 只新增/调整测试用例 | 只新增目录 |

提交正文用中文说明"问题 → 改动 → 证据"，验证命令与结果要写实际执行过的。

## 4. 已知接缝清单

以下是本仓库实测到的、改上游时应当只动这几类位置：

1. 根 `Cargo.toml` 的 `workspace.members`（显式列表，新增 crate 必须加一行）。
2. 目标 crate 的 `Cargo.toml`：optional 依赖 + feature。
3. `drivers/ax-driver/src/pci/mod.rs` 的 `has_pci_endpoint_drivers()` 等特征列表（新增 PCI 驱动加一项）。
4. `os/StarryOS/kernel/src/root.rs` 的 `mod` 列表（新增内核模块加一行）。
5. `os/StarryOS/kernel/src/syscall/mod.rs` 的 `match` 分支（新增 syscall 加分支）。
6. `.github/workflows/*.yml`：本库 CI 入口及上游专用任务的仓库门禁；竞赛逻辑放在 `venuos/scripts/`。
7. `os/StarryOS/kernel/src/perf/bpf.rs`：BPF VM 执行上下文契约的最小修复及其内核回归；探针与测量资产仍放在 `venuos/`。
8. `os/StarryOS/kernel/src/ebpf/{map,mod}.rs`：per-CPU array 的用户态读出布局修复；不复制或修改外部 `kbpf-basic`。
9. `os/StarryOS/kernel/src/task/scheduler_task.rs`：为 BPF 复用已有 IRQ 身份快照，避免退出回调访问已撤销的 PID 角色。
10. `os/StarryOS/kernel/src/task/pid.rs`：删除 BPF 改用 IRQ 快照后无调用方的角色投影方法；角色解析回归继续保留。
11. `os/StarryOS/kernel/src/task/user.rs`：在系统调用分发返回后发布既有 tracepoint 子系统的出口事件，不改动系统调用结果或调度状态。
12. `Cargo.toml` / `Cargo.lock`：固定竞赛侧 kprobe/rbpf 最小源码修复，保留依赖来源与许可证；禁止构建期改写 Cargo 缓存。
13. `os/StarryOS/kernel/src/kprobe.rs`：返回回调迁移的真实内核回归。
14. `tools/qperf/src/{qemu.rs,qemu/ffi.rs,qemu/gate.rs,profiler.rs}`、`tools/qperf/tests/qemu_sample.py` 与
    `tools/qperf/ABI.md`：扩展既有采样器的 QEMU 条件回调、限频及真实采样回归，不在竞赛目录复制工具。
    `tools/qperf/analyzer/src/{main,recording}.rs` 承担 v3 流式严格解码、有界符号缓存、内联帧展示与区间补集选择；
    冻结 ELF 的符号索引只建立一次，避免逐个 PC 重建排序表。
    分段编排、完整性核对及命令行集成回归放在 `venuos/scripts/`。
15. `components/ax-task/src/runtime/{interface,switch}.rs` 及 `sched/system/task_system/dispatch/wake/{activation,on_run_queue}.rs`：在已提交的唤醒边界复制原始时刻与身份，不改变队列规则。
16. `os/arceos/modules/axruntime/src/{clock_event_runtime,diagnostics}.rs` 与 `thread/{mod,runtime_impl}.rs`：注册默认关闭的定时采样与唤醒钩子，沿用现有 IRQ 上下文。
17. `os/StarryOS/kernel/src/tracepoint/{mod,control,sched,cpu}.rs`、`syscall/mod.rs`、`syscall/task/{clone,execve}.rs`：扩展观测事件、单消费者诊断流及 fork/exec 身份；新增工具留在竞赛目录。
18. `fs/ax-fs-ng/src/file/cache/{mod,mapping}.rs`、`os/StarryOS/kernel/src/mm/aspace/{lifecycle,mod}.rs` 与 `aspace/backend/{mod,cow}.rs`、`aspace/lifecycle/fault_around.rs`、`aspace/lifecycle/fault_around/{batch,batch/apply}.rs`：可选缺页诊断、有界只读预映射及邻页批次的发布、取消和回滚。批量路径复用既有页面所有权与 TLB 事务，聚合观测实现留在竞赛目录。
19. `ax-sync` 的互斥锁代际访问器与 `ax-task` 的 PI mutex 慢路径、交接、claim 及 `sched/system/task_system/outcome.rs` 的切换完成边界。缺页诊断 feature 用这些边界和第 15 项的唤醒边界计量选定文件的锁等待。
   `sched/system/task_system/switch/handoff.rs` 在已提交调度决定后记录选中等待者的时间。
   `sched/system/cpu/remote/scheduler.rs` 记录唤醒目标核首次处理调度请求的时间，
   `sched/system/task_system/park_exit/completion.rs` 将实际切入 CPU 交给现有诊断边界核对。
   `sched/system/task_system/dispatch/wake/{placement,on_run_queue}.rs` 在目标等待者的 Fair
   唤醒路径读取已发布的空闲选核状态。`sched/system/task_system/balance.rs` 在现有负载均衡
   交付边界记录迁移原因、队列摘要和发送时间。
20. 驱动探测本身**不需要**接缝：新模块里 `model_register!` + `ProbeKind::Pci/Fdt` 自注册。
21. `fs/ax-fs-ng/src/file/{page,mod}.rs` 与 `file/cache/` 中的 pin、写回、回收和 resize 路径及对应测试。页帧自行释放瞬态 pin；缓存索引允许共享查找与新增 pin，脱离索引必须取得独占权限并检查 pin。
22. `components/ax-task/src/sched/system/task_system/balance.rs` 的 Fair 空闲拉取提交及
   `sched/system/cpu/transaction/observation.rs` 的队列计数观察，允许在源队列锁内保留源核可执行的最后一个线程。
23. `fs/ax-fs-ng/src/root/grow.rs` 的宿主镜像扩容测试：显式禁用扩容预检尚不支持的 `orphan_file`，避免继承宿主格式化默认值。
24. `os/arceos/modules/axmm/src/aspace.rs` 的 `AddrSpace::map_alloc`：已填充页面返回成功前同步清除跨核旧翻译，覆盖 LA64 成对 TLB 的无效半项；回归复用第 13 项的真实内核测试入口。
25. `drivers/ax-driver/src/virtio/block.rs` 的设备能力协商与请求粒度：在既有队列所有权下同步公布有界块数和 DMA segment 上限；功能证明复用 `test-suit/arceos/rust/src/virtio_block_lifecycle/{mod,fault}.rs` 的真实 IRQ、数据读回与复位测试，同步 `test-suit/arceos/rust/cases/virtio-block-lifecycle/README.md` 的说明，不增加另一套驱动或运行时。
26. `os/StarryOS/kernel/src/mm/aspace/vma.rs` 的单地址查询与既有快照测试，以及 `os/StarryOS/kernel/src/kmod/kprint.rs` 的内核 `memset`：查询借用不可变节点、仅克隆返回项；填充在字节前后缀之间使用对齐机器字写入，保持 C ABI、精确写入范围和早期启动对齐要求。
27. `components/axcpu/src/arch/loongarch64/user_copy.S` 的普通用户复制：同对齐余数时增加对齐机器字路径，全部访问沿用普通异常表，存储成功后才推进指针和剩余长度。`os/StarryOS/kernel/src/mm/access.rs` 的内核测试验证范围和故障进度；`test-suit/starryos/qemu/system/mm-transition-safety/src/main.c` 增强既有 COW 复制与父进程隔离判定。
28. `os/StarryOS/kernel/src/mm/loader.rs` 的 ELF 重定位职责与缓存锁范围：动态主程序及解释器按需映射，静态 PIE 保留既有路径；不可变缓存条目可以用稳定引用在 LRU 锁外使用。独立回归新增于 `test-suit/starryos/venuos-elf-interpreter/`，设计与快速迭代证据见 `venuos/MOSSOS-PERFORMANCE.md`。
29. `os/StarryOS/kernel/src/mm/aspace/mod.rs` 的批量 PTE 所有者重复检查：排序独立键数组并检查相邻项，保留原准备和发布顺序、可失败的预分配及回滚边界；复用 fork/COW 和 MM 生命周期回归。
30. `components/cpu-local/src/thread.rs` 的原始 CPU 基址读取：通过既有稳定绑定代际返回原始地址，避免为读取地址再次构造区域对象；初始化、安装、绑定、解绑和 typed CPU 区域访问仍由既有边界负责。
31. 第 18、21 项的邻页接口与批量发布数量可以扩到 32 页，内核通过默认关闭的 `venuos-fault-around-wide` 选择 32 页；默认保留 8 页。缓存窗口位图迁移为 u32，既有 EOF、身份、权限和回滚检查继续执行，测试在原缓存生命周期用例中覆盖完整位图和批量发布。
    同一接缝上的 `venuos-fault-around-adaptive` 候选可依据 VMA 访问建议及同窗已安装文件页缩减私有只读数据映射的推测集合。读取建议复用 `aspace/vma.rs`，缺页发布与撤回仍由第 18 项维护。
32. `os/StarryOS/kernel/src/mm/aspace/objects.rs` 与既有 `batch/apply.rs` 可拆分数据侧准备并在批次首个可执行 PTE 之前统一完成指令缓存同步；单页入口不变。增强 `test-suit/starryos/qemu/system/syscall-test-exec-cache/src/main.c` 既有回归，覆盖 32 页共享与私有映射，设计见 `MOSSOS-PERFORMANCE.md` 第 7 节。
33. `os/StarryOS/kernel/src/mm/aspace/domain.rs` 可提供单页条带闭包临界区，复用同一把 IRQ-save 锁；既有 `mod.rs` 与 `batch/apply.rs` 缺页入口消费它，跨页仍使用按序多条带路径，并增强原有 IRQ 恢复 ktest。
34. 第 18 项的 VMA 策略可通过默认关闭的 `venuos-thp-always` 对匿名 Default 建议尝试现有透明大页路径，继续服从 Avoid、进程禁用和 ExceptAdvised。`vma.rs` 与 `backend/cow.rs` 增强既有策略和 PMD 证明，原 `mm-transition-safety/src/main.c` 扩展大范围、部分保护/撤销及进程开关；设计见 `MOSSOS-PERFORMANCE.md` 第 9 节。

35. 并行 slab 已在第十四、十五轮测量后撤回；设计与 SMP 证据保留于提交 `2c114f7` 和 `MOSSOS-PERFORMANCE.md` 第 14 节。

36. 扩大 inode cache 已在第十六轮无显著收益后撤回，实验与宿主环境证据保留于 `MOSSOS-PERFORMANCE.md` 第 16 节。

37. 第十七轮不可变 COW 来源共享已撤回；888.58 s 未形成稳定独立收益，设计与功能证据保留在 `MOSSOS-PERFORMANCE.md` 第 17 节。

38. 第十八轮映射策略 Arc 实验已撤回；898.34 s 未超过第八轮，原策略按值表示与内部回归均恢复。历史设计见 `MOSSOS-PERFORMANCE.md` 第 18 节。

39. `os/StarryOS/kernel/src/mm/aspace/mod.rs` 的小步堆增长可通过默认关闭的 `venuos-heap-prefault` 复用现有有界 populate 事务；NoMemory 且回滚完成时保留原按需增长回退，PublishedPendingTlb 不重试。`backend/cow.rs` 的真实堆回退/fork 内容回归复用此事务；设计、驻留差异与验证口径见 `MOSSOS-PERFORMANCE.md` 第 21、25 节。

40. 第二十一轮的单键 rmap 内联已在 879.43 s 筛选后撤回；没有超过其前驱 871.79 s，存储与 reservation 实现恢复原表示，设计与证据见 `MOSSOS-PERFORMANCE.md` 第 22 节。

41. `memory/ax-alloc/src/buddy_slab.rs` 的使用量更新可在原外层 heap/IRQ guard 存活期间取得同一统计 raw 锁，避免重复上下文 guard；保留全部 slab IRQ 锁、跨核统计互斥与原快照。词法安全证明、锁顺序与验证见 `MOSSOS-PERFORMANCE.md` 第 24 节。 第四十五轮统计原子没有独立收益，第四十九轮已逐字恢复原统计实现，实验记录见第 51、56 节。

42. `os/StarryOS/kernel/src/syscall/mm/{mmap,placement}.rs` 的非固定映射可由默认关闭的 `venuos-thp-aligned` 偏好 2 MiB 对齐；只覆盖无提示且长度为 2 MiB 整倍数的私有匿名映射，保留 4 KiB 空洞回退、权限及进程禁用。设计与放置回归见 `MOSSOS-PERFORMANCE.md` 第 28 节。

43. `components/cpu-local/src/{pin,thread}.rs` 与 `register/{mod,riscv}.rs` 可在已固定当前上下文的 unsafe 范围复用本地绑定；普通代际稳定读与 switch 发布保持原样。RISC-V LinuxCurrent 使用专用基址观察，其他架构与 TLS 沿用原寄存器读取；证明与验证见 `MOSSOS-PERFORMANCE.md` 第 29 节。

44. 第 18、31、32 项的邻页位图和缓存批量发布可扩为 64 页，默认关闭的 `venuos-fault-around-64` 选择新窗口；默认 8 页与 wide 32 页不变。原缓存映射测试与执行缓存系统用例覆盖 64 页，设计见 `MOSSOS-PERFORMANCE.md` 第 30 节。

45. `os/arceos/modules/axruntime/src/guard/mod.rs` 可把原最终 pending 退出代码移入私有冷函数，保持普通退出内联；不改 token、计数、调度决定或 IRQ 恢复顺序。设计与验证见 `MOSSOS-PERFORMANCE.md` 第 32 节。

构建期 feature 组合一律走 `venuos/configs/*.toml`，不要改动
`scripts/axbuild` 生成的默认配置，也不要改 `os/StarryOS/configs/qemu/*.toml`。

46. `fs/ax-fs-ng/src/file/cache/reclaim.rs` 的登记前清理可通过默认关闭特征有界延长现有干净缓存所有权；严格清理、压力回收和卸载保持原路径。`fs/ax-fs-ng/Cargo.toml` 与 Starry 特征接线沿用既有接缝，设计见 `MOSSOS-PERFORMANCE.md` 第 33 节。

47. `os/StarryOS/kernel/src/mm/aspace/{mod,lifecycle}.rs` 及已登记 `fault_around` 批量路径可让私有缺页计划复用现有不可变 `VmaEntry` Arc，删除 operation 按值副本，保留所有 epoch/PTE/VMA 重验与取消协议；设计见 `MOSSOS-PERFORMANCE.md` 第 34 节；第三十八轮无独立收益后已恢复按值 operation，验证见第 44 节。

48. `components/axcpu/src/interrupt.rs` 与 RV64/LA64 的 `arch/*/interrupt.rs` 可提供保存并关闭全局 IRQ 的共同能力，前两者用原生交换，A64/x86 保留原组合；`axruntime/src/thread/runtime_impl.rs` 仅接入此能力，恢复 cookie、host-test、调度和计数不变。设计与现有嵌套 IRQ 回归见 `MOSSOS-PERFORMANCE.md` 第 36 节。

49. `os/arceos/modules/axruntime/src/guard/mod.rs` 的既有 IRQ-off 入口可在同一 CpuPin 闭包观察 guard 与 hardirq，复用已成立的硬件排斥；不改变 None token 条件、preemption 算法或任何恢复路径。设计见 `MOSSOS-PERFORMANCE.md` 第 38 节。

50. `components/axcpu/src/arch/riscv64/{trap,trap_tls}.S` 的 Rust 陷阱处理器远跳使用 tail，保留已设置的返回地址和原寄存器现场，解除 JAL 距离限制；对应调试契约同步到 `.agents/skills/arch-platform-porting/references/boot-debugging.md`，红绿证据见 `MOSSOS-PERFORMANCE.md` 第 40 节。

51. 第三十五轮 bare slab 内层锁复用已在 840.55 s 筛选后撤回；未超过第三十三轮的 835.98 s。目标条件依赖和私有 raw 分支不保留，设计及两架构功能证据见 `MOSSOS-PERFORMANCE.md` 第 41 节。

52. `components/axcpu/src/arch/riscv64/{trap,trap_tls}.S` 以成对 option push/norelax/pop 保护 CPU 局部绝对偏移的真实基址，防止 LLD 零页松弛错误地改成 x0；默认构建策略不变。同步维护架构调试参考，实际旧镜像故障与修复验证见 `MOSSOS-PERFORMANCE.md` 第 45 节。

53. `os/arceos/modules/axruntime/src/guard/mod.rs` 的 enter_irq 与 with_current_cpu_pin 可复用既有 IRQ 保存能力；`components/axcpu/src/arch/loongarch64/interrupt.rs` 在 IRQ 已关闭时只读 CRMD 并保留 compiler memory clobber，避免冗余写。原 owner、preemption 与恢复规则不变，设计及关键点验证见 `MOSSOS-PERFORMANCE.md` 第 47 节；第四十一轮无独立收益后已恢复原实现。

54. `fs/ax-fs-ng/src/file/cache/mapping.rs` 可复用现有 Prefetch 填充来准备冷文件映射窗口；沿用缓存 mapping 测试模块。Starry 的 `backend/{mod,cow}.rs`、`lifecycle/fault_around.rs`、`vma.rs` 与既有 Cargo 特征接缝承载 MM 窗口和 VMA 政策，不更改原 PTE 发布协议。设计、边界和验证见 `MOSSOS-PERFORMANCE.md` 第 48 节；第四十四轮把可选 I/O 子窗口缩为 8 页；两种冷窗口均无收益，第四十九轮已撤回本项接口与接线，见第 50、56 节。

55. `os/StarryOS/kernel/src/mm/aspace/mod.rs` 的 TLB 请求分发可通过默认关闭特征，把多段或大于一页的实际硬件动作扩大为现有全量失效；请求范围、CPU 目标、发布屏障、同步确认、错误和退休仍走原链。Cargo 特征沿用既有接缝；该实验无独立收益，第四十九轮已撤回特征、分支与专用配置，见 `MOSSOS-PERFORMANCE.md` 第 49、56 节。

56. `components/ax-task/src/sync/bridge/context.rs` 与 `os/arceos/modules/axruntime/src/{sync_provider.rs,guard/mod.rs}` 可在原 ContextOperations 上扩展配对获取，用 native IRQ 保存返回的精确旧位判定原抢占所有权；通用 fallback、全部退出顺序、锁算法与 owner 规则保持原义。原协议测试迁入提供既有 TaskRuntime 的 `os/arceos/modules/axruntime/tests/sync_context_bridge.rs`，使用公开 bridge 和 ax-sync 的上下文常量，避免独立 ax-task 缺少 provider 的链接问题；协议、失败回滚与真实验证见 `MOSSOS-PERFORMANCE.md` 第 52 节。

57. `components/ax-task/src/sync/bridge/{context,spin}.rs` 的既有完整同步事务可定向内联以暴露固定 provider 操作表；不改变协议、原子操作或析构路径，保留 IRQ 指令边界，见 `MOSSOS-PERFORMANCE.md` 第 57 节。第五十三轮因无独立收益撤回配对与定向内联，保留协议测试迁移，见第 60 节。

58. 架构启动调试参考中的冻结产物流程同步说明当前 AXBT/AXKS 的符号归档生成与实际内容校验，避免单独 build 后沿用旧 cpio；实现及回归见 `MOSSOS-PERFORMANCE.md` 第 54 节。

59. `os/StarryOS/kernel/src/mm/aspace/backend/cow/page_index.rs` 可原位替换同起点、同大小区间的失效所有者，沿用 reservation 外部退休与原 prune 规则；扩大区间继续原重叠检查，设计与验证见 `MOSSOS-PERFORMANCE.md` 第 59 节。

60. `os/StarryOS/kernel/src/mm/aspace/mod.rs` 的 MappingPublication 可携带可选预填充意图，复用分类事务的未发布 NoMemory 回退；mmap 入口以默认关闭特征只对有界普通私有匿名映射选择该政策。既有 cow.rs 承载完整失败回归；设计与验证见 `MOSSOS-PERFORMANCE.md` 第 61 节。

61. `os/StarryOS/kernel/src/mm/aspace/mod.rs` 的单区间映射图快照可依赖既有有序唯一迭代，避免为相同键再分配去重树；多区间仍走原 BTreeSet。协议与验证见 `MOSSOS-PERFORMANCE.md` 第 63 节。

62. `os/StarryOS/kernel/src/mm/aspace/mod.rs` 的连续堆增长可通过默认关闭政策消费现有扩展事务的分类结果；`backend/{mod,cow}.rs` 的私有命名判定复用于堆与匿名 mmap，既有堆回归覆盖连续增长和失败。设计及所有权见 `MOSSOS-PERFORMANCE.md` 第 71 节。

63. `os/StarryOS/kernel/src/mm/aspace/mod.rs` 的保护验证可顺带判断完整同权限覆盖，默认关闭政策仅在无待确认 TLB 和无修复状态时保留原 PTE；原保护回滚用例覆盖 fork/COW 语义，设计见 `MOSSOS-PERFORMANCE.md` 第 72 节。

64. `os/StarryOS/kernel/src/file/mod.rs` 与 `syscall/fs/{lock,mod}.rs`、`syscall/mod.rs` 可复用现有 flock StatePin，将有界状态查询放在关闭路径的全局 FD 扫描之前；新增入口仅 crate-private，公共释放签名及原清理/唤醒顺序不变。默认关闭政策和真实锁生命周期验证见 `MOSSOS-PERFORMANCE.md` 第 75 节。 同一位置也可在描述符移出表后用 `Arc::get_mut` 判定文件无强弱别名，直接执行既有的最后描述符释放路径。

65. `os/StarryOS/kernel/src/mm/aspace/vma.rs` 的保护更新可在边界完全不变时沿原位置复制更新 payload，并复用原坐标变换减少临时片段；原持久快照、聚合量和邻接合并保持，既有保护 successor 与 MM 回归验证，见 `MOSSOS-PERFORMANCE.md` 第 77 节。

66. `os/StarryOS/kernel/src/mm/aspace/vma.rs` 的私有 AVL 平衡可直接从准备好的 entry/左右子树构造最终单旋或双旋结果，避免临时根分配；共享旧节点、聚合量及事务边界不变，见 `MOSSOS-PERFORMANCE.md` 第 78 节。

67. `os/StarryOS/kernel/src/mm/aspace/{vma,mod}.rs` 可在原不可变根内借用短期 entry/snapshot，并在单项且无可合并邻居时省去收集向量；原拥有型查找、缺页跨阶段所有者和合并规则不变，见 `MOSSOS-PERFORMANCE.md` 第 79 节。

68. `os/StarryOS/kernel/src/mm/aspace/mod.rs` 的写权限能力检查可在完整单 VMA 覆盖时借用原 operation，并仅收集实际共享文件 lease；原能力、seal、最大权限与逐片段提交不变，既有 Linux 对照缺口和验证见 `MOSSOS-PERFORMANCE.md` 第 80 节。

69. `os/arceos/modules/axruntime/src/guard/mod.rs` 的 IRQ 入口可在硬件已关闭时保留 compiler fence 而省去重复状态写入；原 bool、状态计数、所有者和退出顺序保持，关键双架构验证及设计见 `MOSSOS-PERFORMANCE.md` 第 81 节。

70. 第 46 项原缓存登记清理的保留目标可用单调 wide 特征从 128 扩为 512；复用原登记表、压力回收、严格清理及既有通用证明，设计与资源代价见 `MOSSOS-PERFORMANCE.md` 第 83 节。

第七十七轮撤回第 65 项原位置保护更新和第 66 项最终 AVL 节点构造，恢复第六十九轮生产实现；第 67 项短期借用与无合并分支独立保留。历史设计和验证记录不删除，完整测量与恢复边界见 `MOSSOS-PERFORMANCE.md` 第 84 节。

第七十八轮撤回第 69 项条件 IRQ 写入，原入口逐字恢复；代码生成与缓存组合及完整结果见 `MOSSOS-PERFORMANCE.md` 第 85 节。

71. `os/StarryOS/kernel/src/mm/aspace/{mod,backend/cow}.rs` 的保护事务可按默认关闭策略复用既有 rmap 独占证明，对严格匹配的 Present 私有匿名 slot 恢复写权限；零页、文件、LazyFree、共享和旧 TLB 义务保留原写缺页，红绿证明及完整约束见 `MOSSOS-PERFORMANCE.md` 第 86 节。

第八十一轮新增保护后可选预填充候选，仍限定在第 71 项原映射/保护事务边界，默认关闭且必须保留发布与回滚分类；设计见 `MOSSOS-PERFORMANCE.md` 第 87 节。

第八十二轮在同一第 71 项接缝内增加默认关闭的保护/预填充合并发布候选；只允许 fresh 无旧 occupied leaf 区间，完整 mapping 回滚和 mandatory 失败传播见 `MOSSOS-PERFORMANCE.md` 第 88 节。

第八十三轮在已登记 VMA 树与保护接缝中增加默认关闭的 consuming 临时根复用；共享旧节点仍由安全 Arc 路径复制，原 AVL 旋转与单一聚合公式不变，设计见 `MOSSOS-PERFORMANCE.md` 第 89 节。

第八十四轮继续在原 VMA/保护接缝中消耗尚未发布的邻近合并输入，并复用片段坐标检查先构造最终权限 body；共享快照、原旋转和所有失败协议不变，设计见 `MOSSOS-PERFORMANCE.md` 第 90 节。

第八十五轮在原保护事务接缝中复用已有 fresh-PTE 发布，局限于严格无旧页表叶/slot/swap/拆分的候选；本地刷新、原 footprint 和旧远程义务不变，设计见 `MOSSOS-PERFORMANCE.md` 第 91 节。

72. `os/StarryOS/kernel/src/pseudofs/dev/tty/terminal/job_axtest.rs` 的既有前台锁上下文回归可用有界观察任务和持锁者真实停放，强制PI mutex进入睡眠等待；保留全部IRQ、前台组、阻塞与完成断言，不改变生产TTY或锁实现。旧用例允许合法owner spinning却强求Blocked的红绿证据见`MOSSOS-PERFORMANCE.md`第97节。

73. `components/axcpu/src/arch/riscv64/{capability,local_state,timer}.rs` 与 `platforms/someboot/src/arch/riscv64/mod.rs` 可在原系统定时器边界加入每核 Sstc 探测与直接比较器写入，保留不可访问时的 SBI 回退、原截止时间与中断语义。探测复用原 CSR 临时向量，状态存于原 CPU 保留区，不新增全局逐核表；设计与验证见 `TIMER-SSTC.md`。

74. `components/axcpu/src/mmu.rs`、RV64 的 `arch/riscv64/{mmu,asm}.rs` 与 `platforms/someboot/src/{fdt/{mod,riscv_isa}.rs,smp/{mod,cpu_iter}.rs,arch/riscv64/mod.rs}` 以及 `os/StarryOS/kernel/src/mm/aspace/lifecycle{.rs,/fault_around/batch.rs}` 可扩展真实 Svvptc 能力发现与新 PTE 缺页收尾更新：复用启动选中的 FDT 和 hart 集合，仅在全部 hart 明确支持时省略新 PTE 的预防性本地失效；保留通用映射、旧翻译变更和跨核退休义务。设计与验证见 `SVVPTC.md`，同步维护架构技能中的启动交接说明。

75. `os/StarryOS/kernel/src/mm/aspace/backend/cow.rs` 可通过默认关闭的 `venuos-fork-defer-flush`，仅在 RV64 为从未安装的 fork 子页表复用 `MapConfig::flush=false`；首次安装仍刷新传入 ASID，父 COW 降权和全部回滚/退休义务不变。设计与验证见 `FORK-PTE-FLUSH-20261129.md`。

76. `os/StarryOS/kernel/src/mm/aspace/backend/file.rs` 可内联保留单个待发布的 `CachedPagePin`，多个发布者仍动态增长；原 page-index mutex、页面身份、epoch、LIFO 消费与最后一次 finish/cancel 边界不变。设计、元数据代价和专项对照见 `FAULT-PUBLICATION-20261130.md`。

77. `os/StarryOS/kernel/src/mm/aspace/{mod.rs,backend/mod.rs,lifecycle.rs,lifecycle/fault_around/batch/apply.rs}` 的缺页发布接缝可记录连续的 4 KiB 空叶安装，供已准备好的匿名或有缓存 backing 的 COW 页在原 MM 锁内重验。权限变更、替换和 pending TLB 继续使用既有事务；验收见 [同一地址空间的缺页并发](FAULT-CONCURRENCY-20261201.md)。
78. `os/StarryOS/kernel/src/mm/aspace/{mod.rs,lifecycle.rs,advice.rs}` 的 VMA 提交接缝可向持有 `MmPin` 的读者发布持久树根。元数据事务负责替换已提交根，缺页读者在 MM mutex 外遍历树，在锁内重验。见[同一地址空间的缺页并发](FAULT-CONCURRENCY-20261201.md)。

79. `memory/page-table-generic` 的 deposit 可在层级受保护时单独访问已有末级表中的一个 4 KiB 描述符。Starry 的 `SharedAddrSpace` 负责普通访问与异页安装之间的互斥，MM 构造、fork、exec 及持有者使用同一入口。映射所有者和回执的提交范围见[异页安装](FAULT-CONCURRENCY-20261201.md#61-安装与撤回)。
80. Starry 的缓存 COW 后端及缺页窗口可按独立 feature 对私有可写文件映射预装只读邻页，策略依据 VMA 读模式及相邻文件 slot。见[私有文件读窗口](FAULT-CONCURRENCY-20261201.md#62-私有文件读窗口)。

81. `os/StarryOS/kernel/src/{entry.rs,task/resources.rs,syscall/task/clone.rs}` 在创建首个用户进程时计算 `RLIMIT_NPROC` 初值，派生新进程时从调用者的既有资源限制表继承软硬限值。回归在 `test-suit/starryos/qemu/system/syscall-test-prlimit64/src/main.c`。

82. `net/ax-net/src/{lib,listen_table,router,tcp}.rs` 和 ax-net、Starry 内核清单可为竞赛选配开启 IPv4 回环连接的 Minshall 发送策略。主动连接按源地址查路由，被动连接保留入接口并核对已接受的端点。开启时协议实现来自 `venuos/patches/smoltcp`，默认仍使用注册表包。

83. `fs/ax-fs-ng/src/file/cache/{read.rs,tests/read.rs}` 可在短用户态读取中使用有界栈上快照，保留跨页、重入与短写进度。

`fs/rsext4/src/ext4/fs.rs`。已解析的 inode 查询与完整磁盘记录查询共享 inode 表定位、缓存和错误处理。

* `os/StarryOS/kernel/src/syscall/fs/stat.rs` 的 `statx` 输出复用本内核已有的 ABI 字段编码器，在内核栈中填入字段后一次写回用户空间。
* `fs/ax-fs-ng/src/fs_core/context.rs` 的目录跟踪路径解析复用末端目录检查。`test-suit/starryos/qemu/system/bugfix-bug-open-trailing-slash/src/main.c` 使用文件和符号链接验证带尾斜杠的元数据查询。

## 5. 登记与检查

- 台账：`venuos/UPSTREAM.md`（人读） + `venuos/upstream-touched.txt`（机器读的允许列表）。
- 允许列表支持用 `/` 结尾表示整个目录，新测试用例目录用一条目录项即可。
- 提交前运行：

  ```sh
  venuos/scripts/check-seams.sh
  ```

  它对比上游基线，列出所有 `venuos/` 之外的改动；未登记的路径直接失败。新增接缝必须
  在**同一个提交**里更新台账。
- 基线 commit 记录在 `venuos/upstream-base.txt`；仓库添加了 `upstream` remote 时脚本会优先用
  `git merge-base HEAD upstream/dev`。

## 6. 与上游同步

1. 上游作为 remote：`git remote add upstream git@github.com:rcore-os/tgoskits.git`。
2. 同步用 `git rebase upstream/dev`，**不要 merge**：两边是无关历史，merge 只会制造噪音。
3. rebase 冲突预期只出现在第 4 节的接缝位置；冲突解决后重跑：
   `cargo xtask starry build --arch {riscv64,loongarch64}` + 一次 BuildStorm 冒烟。
4. 基线推进（换到更新的上游提交）时：更新 `venuos/upstream-base.txt`、跑一次完整验证、
   在 `venuos/BASELINE.md` 追加新的基线记录，不要改写旧记录。

## 7. 验证要求

遵循根 `AGENTS.md` 第 2 章，另外补充竞赛侧要求：

| 改动类型 | 必须执行 |
| --- | --- |
| Rust 代码 | `cargo fmt`、`cargo xtask clippy --package <受影响包>`、受影响定向测试 |
| 驱动新增/修改 | 两架构构建；对应 QEMU 接线下的启动与设备探测（RV: virtio-mmio，LA: virtio-pci） |
| 性能相关 | 日常调优使用官方镜像 + STLBPS 修复版 QEMU；阶段回归显式切回比赛版。固定 `-smp/-m`，三次取中位数，profiling 与计时分开 |
| 文档/规范 | 只检查差异、引用与脚本可执行性 |

BuildStorm 计时的固定口径见 `venuos/BUILDSTORM.md` §6。

从 2026-11-30 起，新调优实验默认使用 `~/opt/qemu-10.0.2-stlbps/bin`：LA64 为已完成三轮 BuildStorm 的 STLBPS 修复二进制，RV64 保留原官方二进制。Venuos 与同架构 Linux 必须使用相同模拟器、核数和内存；发展到阶段节点后再用 `QEMU_BIN_DIR=~/opt/qemu-10.0.2/bin` 回归比赛版本。两组结果分别标注，不混算基线。历史冻结 manifest 与已归档驱动不改写，新实验不得未经核对直接继承旧脚本中的官方路径。切换与安装见 [ENVIRONMENT.md](ENVIRONMENT.md#43-调优默认模拟器)。

## 8. 反模式

- **把内核复制到 `venuos/` 再改**：差异会指数增长，上游同步彻底断掉。
- **用 `build.rs`、`#[path]`、补丁脚本"A 注入"模块**：Rust 模块树是静态的，这类做法只会让
  构建不可调试。
- **用 LKM/kmod 承载驱动或性能路径**：`os/StarryOS/lkm/` 只覆盖很小的模块面，运行期加载
  也增加 BuildStorm 的不确定性。
- **顺手重构**：接缝提交里不做格式化之外的改动；`fix` 提交里不做无关重命名。
- **为了"零改上游"而绕开中央分发**：重写 syscall 表、自建驱动注册表，维护成本远高于改一行。

## 9. 提交前检查清单

1. `venuos/scripts/check-seams.sh` 通过，或本提交同时更新了台账。
2. `git diff` 里没有未登记的既有文件改动。
3. Rust 改动跑了 `cargo fmt` + 对应 `cargo xtask clippy`；bug 修复有回归测试且证明过"修前失败、修后通过"。
4. 文档引用的路径/命令真实存在，命令是实际执行过的。
5. 提交标题符合第 3 节的分类，正文写清问题、改动与证据。
