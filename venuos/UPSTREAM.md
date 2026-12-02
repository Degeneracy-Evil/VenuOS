# 上游接缝台账

本文件记录 Venuos 相对上游基线的**所有**改动，供 rebase、评审与回馈上游使用。
机器可读的允许列表是同目录下的 `upstream-touched.txt`，由 `venuos/scripts/check-seams.sh` 校验。

- 上游仓库：`https://github.com/rcore-os/tgoskits`
- 基线 commit：见 `venuos/upstream-base.txt`（`ef5b1fa3d9be768abf530bde76124a98d935d910`，`dev` 分支 tip）
- 记录规则：`venuos/` 之外每出现一个新路径或新改动，都要在同一提交里登记表格与允许列表。

## 1. 已登记改动

| 路径 | 类别 | 原因 | 引入提交 |
| --- | --- | --- | --- |
| `os/StarryOS/kernel/src/file/mod.rs` | perf | 关闭时先检查是否独占打开文件描述；存在强或弱别名时仍以完整 FD 表扫描判定最后一个描述符。借鉴 MossOS `87d4eded` 的关闭路径，在本项目使用标准库独占性检查。 | `perf(starry-kernel): skip the final descriptor scan for unaliased files` |
| `os/StarryOS/kernel/src/syscall/fs/stat.rs` | perf | `statx` 逐字段填充零初始化输出并一次写回。参考 Anemone 828c9d2c 的 `fs/api/stat/statx.rs` 和 Linux v6.12 的 `cp_statx`，实现复用现有 `write_abi_fields`。 |
| `fs/ax-fs-ng/src/fs_core/context.rs`、`test-suit/starryos/qemu/system/bugfix-bug-open-trailing-slash/src/main.c` | fix/test | 路径跟踪接口复用已有的目录终止检查，覆盖普通文件和带尾斜杠的符号链接在 fstatat/statx 下的返回值与类型。 | `fix(ax-fs-ng): honor trailing directory requirements in traced lookups` |
| `Cargo.toml`、`Cargo.lock`、`net/ax-net/{Cargo.toml,src/{lib,listen_table,router,tcp}.rs}`、`os/StarryOS/kernel/Cargo.toml` | 竞赛选配 | 给已核实使用回环接口的 IPv4 TCP 连接选择本地 smoltcp 0.13.1 发送策略，保留默认发布版依赖。发布 SHA、0BSD 许可和改动范围见 `venuos/patches/smoltcp/ORIGIN.json`。选配构建中 ax-net 导出的协议类型来自该本地包。 | `perf(ax-net): enable Minshall TCP on competition loopback connections` |
| `os/StarryOS/kernel/Cargo.toml` | seam | 增加默认关闭的 `tlsf` feature，转发至已有 `ax-alloc/tlsf`，用于 BS-01 分配器对照；遵循 DEVELOPMENT §4.2 的 Cargo feature 接缝。 | `seam(starry-kernel): expose existing TLSF allocator selection` |
| `os/StarryOS/kernel/src/mm/loader.rs` | fix | `map_elf` 把 VMA 的 `maximum` 权限位设成初始权限，导致只读代码段无法被 `mprotect` 扩写；官方 BuildStorm 镜像里的 `rustup` 带文本重定位，glibc 依赖该操作，缺了它所有工具链命令都失败。改为用 `backend.maximum_mapping_flags(flags)` 作为信封（与 `sys_mmap` 一致）。 | `95f38bd` |
| `test-suit/starryos/qemu/system/test-mprotect-maywrite/` | test | 上述修复的回归用例：文本段可临时加写并恢复执行、只读 fd 的私有映射可加写且写入不落盘。未修复内核 13 pass/1 fail，修复后 14 pass/0 fail。 | `95f38bd` |
| `AGENTS.md` | docs | 增加"Venuos 竞赛分支"一节，指向 `venuos/DEVELOPMENT.md` 与接缝检查脚本。 | `docs(venuos): add development rules and upstream seam ledger` |
| `README.md` | docs | 仓库树与正文各加一行，指向 `venuos/`。 | 同上 |
| `README_CN.md` | docs | 同上（中文版）。 | 同上 |
| `drivers/ax-driver/src/virtio/block_pci.rs` | seam | VirtIO 块设备的 PCI 通路：`ProbeKind::Pci` 探测、INTx 绑定解析，以及读清零 ISR 字节的硬中断端点。块运行时（提交事务、完成排空、复位状态）在 `virtio/block.rs` 里是私有的，PCI 侧只能复用同一文件树，无法按 `DEVELOPMENT.md` §2 做成 `venuos/drivers/` 独立 crate。 | `seam(ax-driver): add virtio-blk PCI transport` |
| `drivers/ax-driver/src/virtio/mod.rs` | seam | 一行 `mod block_pci` 声明，只在 `virtio-blk-pci` 下挂载。 | 同上 |
| `drivers/ax-driver/src/virtio/block.rs` | seam | 把 `register_fdt_transport` 的注册尾部抽成共享入口 `register_transport_with_irq`，控制器字段 `irq_regs: Option<MmioRaw>` 改为 `irq: Option<Box<dyn HardIrqHandler>>`。必须改的原因：MMIO 用 0x60/0x64 状态寄存器确认中断，PCI 用读清零的 ISR 字节，两者不能共用一个处理器。DMA 一致性校验抽成 `ensure_coherent_dma`，由两条 probe 在映射寄存器 / 取走 PCI 端点之前各自调用（不往后移到共享入口，否则被拒设备会留下泄漏映射和半初始化 transport）。除入口拆分外行为不变（RISC-V `virtio-mmio` 已实测同路径 I/O 正常）。 | 同上 |
| `drivers/ax-driver/Cargo.toml` | seam | 新增 `virtio-blk-pci = ["virtio-blk", "pci"]`，与 `ahci`/`ahci-fdt` 的“按传输分 feature”写法一致，避免 `virtio-blk` 单独使用时被强制拉入 PCI 栈。 | 同上 |
| `drivers/ax-driver/build.rs` | seam | `VIRTIO_DEV_FEATURES` 增加 `virtio-blk-pci`，使 `cfg(virtio_dev)` 成立，从而复用 `pci::take_virtio_transport`。 | 同上 |
| `drivers/ax-driver/src/pci/mod.rs` | seam | 三处：`has_pci_endpoint_drivers()` 加 `virtio-blk-pci` 一项；`take_virtio_transport` 返回类型补 `+ Send`（`PciTransport` 本身已是 `Send`，对既有调用方是放宽）；新增 `is_virtio_device_type()`（`pub(crate)` + `cfg(all(virtio_dev, feature = "virtio-blk-pci"))`，与 `take_virtio_input_transport` 的可视性/门控风格一致），让需要在取走 PCI 配置空间之前读 ISR 能力的探测能对无关设备返回 `NotMatch`，而不是报错。 | 同上 |
| `.github/workflows/venuos.yml` | seam | 私有库 Venuos CI 入口：托管运行器、公开固定镜像、双架构竞赛构建和 QEMU 回归。 | `fix(ci): adapt workflows for private Venuos development` |
| `.github/workflows/ci.yml` | seam | 本库改由 Venuos CI 接管，保留上游工作流供其他仓库使用。 | `fix(ci): adapt workflows for private Venuos development` |
| `.github/workflows/starry-apps.yml` | seam | 上游专用工作流限定在 `rcore-os/tgoskits` 执行，避免本库依赖上游镜像、发布权限和 `dev` 分支。 | `fix(ci): adapt workflows for private Venuos development` |
| `.github/workflows/docs.yml` | seam | 上游专用工作流限定在 `rcore-os/tgoskits` 执行，避免本库依赖上游镜像、发布权限和 `dev` 分支。 | `fix(ci): adapt workflows for private Venuos development` |
| `.github/workflows/container-publish.yml` | seam | 上游专用工作流限定在 `rcore-os/tgoskits` 执行，避免本库依赖上游镜像、发布权限和 `dev` 分支。 | `fix(ci): adapt workflows for private Venuos development` |

| `os/StarryOS/kernel/src/perf/bpf.rs` | fix | BPF VM 执行全程保持当前 CPU 和 IRQ 状态，满足 per-CPU map 借用前提；真实解释器 helper 回归在修前得到 0、修后得到 1，并核对嵌套和返回时 IRQ 恢复。 | 本轮性能探测修复 |

| `os/StarryOS/kernel/src/ebpf/map.rs` | fix | per-CPU array 查询按 8 字节对齐拼接全部 CPU 槽位，锁内只复制内核缓冲，释放锁后写用户内存；普通 map 保持单个值布局，同一次查询只取得一次 fd 引用，越界键转换为 Linux 的 ENOENT。八线程 8000 次调用在原实现只读出 1000，复用探针系统验证。 | 本轮性能探测修复 |
| `os/StarryOS/kernel/src/ebpf/mod.rs` | seam | 将 map lookup 分派到上述适配入口，并补齐 Linux helper 8（当前逻辑 CPU id）；helper 注册表回归及八 CPU 槽位探针覆盖注册与返回值。helper 14 复用 IRQ 身份快照，修复退出返回探针中的 PID 角色断言崩溃。 | 同上 |

| `test-suit/starryos/qemu/system/bpf-percpu-read/` | test | 直接 bpf 系统调用验证全部 CPU 槽位、3 字节值的 8 字节对齐和零填充、输出边界、ENOENT 无输出副作用及 EFAULT。 | 本轮性能探测修复 |

| `os/StarryOS/kernel/src/task/scheduler_task.rs` | fix | 从已有 IRQ 身份快照读 root namespace 的 tgid/tid，BPF 返回探针在 exit 撤销 PID 角色后仍可读取，不重入任务注册表。 | 本轮性能探测修复 |

| `os/StarryOS/kernel/src/task/pid.rs` | fix | 移除失去唯一生产调用方的 visible_thread_number；原测试的 resolve_role::<Tid> 拒绝断言继续覆盖同一角色规则。 | 本轮性能探测修复 |

| `os/StarryOS/kernel/src/syscall/mod.rs` | seam | 增加 raw_syscalls:sys_exit 定义，复用既有事件布局与注册所有者。 | 返回探针修复阶段 |
| `os/StarryOS/kernel/src/task/user.rs` | seam | 分发完成且任务未终止时发布 sys_exit，采集发生在 ptrace 出口 stop 与信号/重启处理前。 | 同上 |

| `Cargo.toml`、`Cargo.lock` | seam | 将 kprobe 0.6.0 / rbpf 0.4.1 解析到 venuos/patches 下的最小 CPU-anchor / JMP 立即数扩展修复，保留原包逐文件哈希与许可证。 | 返回探针修复阶段 |
| `os/StarryOS/kernel/src/kprobe.rs` | test | 返回回调强制迁移后验证目标 CPU 身份与返回值，原依赖真实 QEMU 中 panic。 | 同上 |

说明：表格里的"类别"取值 `fix`（改既有函数体）、`seam`（注册接缝）、`test`（新增用例目录）、
`docs`（上游文档的一行指针）。

本轮观测工具扩展复用既有 qperf，新增接缝集中登记如下；逐 vCPU scoreboard 的所有权与采样偏差见
[OBSERVABILITY.md](OBSERVABILITY.md)。

| 路径 | 类别 | 原因 | 引入提交 |
| --- | --- | --- | --- |
| `tools/qperf/src/qemu.rs` | fix | 在既有翻译回调注册条件执行钩子，退出后统计并释放资源。 | qperf 开销修复阶段 |
| `tools/qperf/src/qemu/ffi.rs` | seam | 精确绑定 QEMU v11.1.1 scoreboard 与条件回调 API。 | 同上 |
| `tools/qperf/src/qemu/gate.rs` | fix | 唯一拥有 scoreboard，按逐 CPU 和停止后求和的契约封装 FFI。 | 同上 |
| `tools/qperf/src/profiler.rs` | fix | 显式配置回调门限，原子时间限频与执行/回调次数报告。 | 同上 |
| `tools/qperf/tests/qemu_sample.py` | test | 在真实 QEMU 中验证筛选前后的精确计数、有效调用栈与零丢失。 | 同上 |
| `tools/qperf/ABI.md` | docs | 同步新增 ABI、所有权、限频及回归责任。 | 同上 |
| `tools/qperf/analyzer/src/main.rs`、`tools/qperf/analyzer/src/recording.rs` | fix / seam | 当前 v3 采样链改用逐条严格解码，拒绝残缺尾记录；符号缓存有界且淘汰不丢样本，冻结 ELF 索引只构建一次，增加区间补集和物理帧展示选项，沿用原始记录格式。回归在 `venuos/scripts/test_qperf_exports.py`，旧分析器遇到 250 条有效记录后的残缺记录仍返回 0。 | 全程火焰图工具改进 |

### 1.1 定向 CPU、调度与等待观测

所有生产者仅复制事件，调度对象所有权保持在 ax-task；单消费者与 IRQ 生命周期见 [OBSERVABILITY.md](OBSERVABILITY.md)。

| 路径 | 类别 | 原因 | 引入提交 |
| --- | --- | --- | --- |
| `components/ax-task/src/runtime/interface.rs` | seam | 调度状态提交后的有界唤醒事件。 | 定向观测阶段 |
| `components/ax-task/src/runtime/switch.rs` | seam | 调度状态提交后的有界唤醒事件。 | 定向观测阶段 |
| `components/ax-task/src/sched/system/task_system/dispatch/wake/activation.rs` | seam | 有界唤醒事件和目标 PI 等待者的队列发布时间。 | 定向观测阶段 |
| `components/ax-task/src/sched/system/task_system/dispatch/wake/on_run_queue.rs` | seam | 有界唤醒事件、目标 PI 等待者的队列发布时间和保留原队列时的空闲候选状态。 | 定向观测阶段 |
| `components/ax-task/src/sched/system/task_system/dispatch/wake/placement.rs` | seam | 记录目标 PI 等待者初次 Fair 选核时的空闲候选状态。 | 定向观测阶段 |
| `os/arceos/modules/axruntime/src/clock_event_runtime.rs` | seam | 默认关闭的运行时观测钩子与原始中断上下文。 | 定向观测阶段 |
| `os/arceos/modules/axruntime/src/diagnostics.rs` | seam | 默认关闭的运行时观测钩子与原始中断上下文。 | 定向观测阶段 |
| `os/arceos/modules/axruntime/src/thread/mod.rs` | seam | 默认关闭的运行时观测钩子与原始中断上下文。 | 定向观测阶段 |
| `os/arceos/modules/axruntime/src/thread/runtime_impl.rs` | seam | 默认关闭的运行时观测钩子与原始中断上下文。 | 定向观测阶段 |
| `os/StarryOS/kernel/src/tracepoint/mod.rs` | seam | 注册诊断流与动态健康节点，每次查找拥有独立的不可变 SeqObject。 | 定向观测阶段及快照修复 |
| `os/StarryOS/kernel/src/tracepoint/control.rs` | fix | 生成一次性的只读健康快照，避免 VFS 分段读取时重生成不同宽度的计数。 | 定向观测阶段及快照修复 |
| `os/StarryOS/kernel/src/tracepoint/sched.rs` | seam | 复用逐 CPU 延迟环，当前写入 CPU 拥有槽位，原始事件 CPU 单独保留；堆上预分配容量覆盖全量回归峰值。 | 定向观测阶段 |
| `os/StarryOS/kernel/src/tracepoint/cpu.rs` | seam | 扩展诊断记录与进程身份，复用既有 tracepoint 所有者。 | 定向观测阶段 |
| `os/StarryOS/kernel/src/syscall/mod.rs` | seam | 扩展诊断记录与进程身份，复用既有 tracepoint 所有者。 | 定向观测阶段 |
| `os/StarryOS/kernel/src/syscall/task/clone.rs` | seam | 扩展诊断记录与进程身份，复用既有 tracepoint 所有者。 | 定向观测阶段 |
| `os/StarryOS/kernel/src/syscall/task/execve.rs` | seam | 扩展诊断记录与进程身份，复用既有 tracepoint 所有者。 | 定向观测阶段 |

缺页定向测量通过 feature 接入，聚合及运行工具位于 `venuos/`。

| 路径 | 类别 | 原因 |
| --- | --- | --- |
| `Cargo.toml`、`Cargo.lock`、`fs/ax-fs-ng/Cargo.toml`、`os/StarryOS/kernel/Cargo.toml` | seam | 注册独立诊断 crate 和可选依赖。 |
| `fs/ax-fs-ng/src/file/cache/{mod,mapping}.rs` | seam | 可选测量包装统一的页缓存 guard，在发布入口关联设备与 inode，聚合实现在竞赛诊断 crate。 |
| `os/StarryOS/kernel/src/mm/aspace/{lifecycle,mod}.rs`、`aspace/backend/{mod,cow}.rs`、`aspace/lifecycle/fault_around.rs` | seam | 在规划、提交、准备和 TLB 边界加入可选计时，在既有 MM/缓存锁内观测同 VMA 邻页，记录成功 PTE 发布供 fault-around 回放。 |
| `os/StarryOS/kernel/src/tracepoint/{mod,control}.rs` | seam | 注册有界测量窗口与只读报告。 |

PI 交接诊断延伸现有缺页测量，匹配的是已分配的锁代际。

| 路径 | 类别 | 原因 |
| --- | --- | --- |
| `components/ax-task/Cargo.toml`、`os/arceos/modules/{axruntime,axsync}/Cargo.toml` | seam | 转发默认关闭的诊断 feature。 |
| `os/arceos/modules/axsync/src/mutex/mod.rs` | seam | 按现有代际字段读取稳定诊断身份。 |
| `components/ax-task/src/sync/mutex/{mod,pi_core}.rs` | seam | 通过当前等待令牌保留一次交接的测量边界。 |
| `components/ax-task/src/sched/system/task_system/pi/operations.rs` | seam | 在现有 wait lock 下为 ownerless 发布和领取打时间戳。 |
| `components/ax-task/src/sched/system/task_system/pi/mod.rs` | seam | 将选定等待者的交接标识带到唤醒入口。 |
| `components/ax-task/src/sched/system/task_system/outcome.rs` | seam | 在真实的上下文切换完成后记录选定等待者上 CPU 的时间。 |
| `components/ax-task/src/sched/system/task_system/switch/handoff.rs` | seam | 在已提交的切换计划中记录调度器选中目标 PI 等待者的时间。 |
| `components/ax-task/src/sched/system/cpu/remote/scheduler.rs` | seam | 记录唤醒目标核首次观察调度请求的时间。 |
| `components/ax-task/src/sched/system/task_system/park_exit/completion.rs` | seam | 为切入观测提供已有的 CPU 所有者身份。 |
| `components/ax-task/src/sched/system/task_system/balance.rs` | seam, perf | 记录负载均衡交付，并在 Fair 空闲拉取的源队列事务中保留源核可执行的最后一个线程。 |
| `components/ax-task/src/sched/system/cpu/transaction/observation.rs` | perf | 从持锁的源队列读取可运行数。 |
| `fs/ax-fs-ng/src/file/page.rs` | perf | 将缓存页 pin 计数放到被 pin 持有的页帧。 |
| `fs/ax-fs-ng/src/file/cache/{mod,mapping,reclaim,resize,fill/mod,writeback/pages}.rs` | perf | 析构 pin 时直接释放份额，所有脱离索引路径在缓存锁下检查页帧是否仍被 pin。 |
| `fs/ax-fs-ng/src/file/cache/tests/{mapping,writeback_progress,writeback_batches}.rs` | perf | 验证多个瞬态 pin 的独立生命周期和写回取消后的释放。 |

### 1.2 根文件系统扩容测试

`fs/ax-fs-ng/src/root/grow.rs` 属于 `fix`：已有宿主镜像回归的 `mkfs.ext4` 参数增加
`-O ^orphan_file`。宿主默认启用该特性时，`GrowthLayout::check` 返回 `Unsupported`，
`growth_capacity_if_supported` 将其转成 `None`，保留原容量，导致 48 MiB 到 96 MiB 的断言失败。
此处仅固定测试夹具，不扩大生产扩容支持范围，不改变正式根镜像；容量、内容保留及
`e2fsck` 判定继续使用原回归。原因与验证记录见 [BUILDSTORM-OPTIMIZATION.md](BUILDSTORM-OPTIMIZATION.md) 第 6.56 节。

### 1.3 内核分配映射的跨核可见性

`os/arceos/modules/axmm/src/aspace.rs` 属于 `fix`：`AddrSpace::map_alloc(populate=true)`
成功安装 PTE 后，将整个范围加入现有 `TlbGather`，等待同步失效确认后才返回成功。
新虚拟页也可能已有无效翻译，LA64 上可由相邻页面的成对 refill 留下。
确认失败沿用地址空间的隔离重试所有权，并向调用方返回错误，禁止把该映射当作可访问页面。
不改变延迟分配、填充失败回滚或探针析构顺序。

`os/StarryOS/kernel/src/kprobe.rs` 中已有的工作区回归验证远端先访问邻页，再填充目标页后的
实际读取；同一断言在旧实现失败，修复后验证结果见
[BUILDSTORM-OPTIMIZATION.md](BUILDSTORM-OPTIMIZATION.md) 第 6.58 节。
这修复了探针原指令页所用分配路径中的真实缺陷；历史 panic 未保存 TLB/PTE 现场，仍不声称
已经证明那一次故障的唯一原因。

### 1.4 VMA 查询与内核填充

`os/StarryOS/kernel/src/mm/aspace/vma.rs` 与 `os/StarryOS/kernel/src/kmod/kprint.rs`
属于 DEVELOPMENT §4.26 的性能改动。`VmaMap::lookup_entry()` 借用树节点下降，命中即返回，
只克隆返回的 entry；旧根及返回项的生命周期不变。内核实际导出的 `memset()` 在对齐前缀后
按机器字填充，尾部仍逐字节处理，不越界访问、不要求调用方增加对齐，也不使用 SIMD。
VMA 查询复用快照测试并覆盖半开区间边界；填充回归验证长度、非对齐、字节截断、返回指针及范围外哨兵。
这些函数由原内核模块和符号解析直接调用，不能迁至 `venuos/` 或另设覆盖符号；实现保留为最小函数体改动。
实现边界、其他逐字节路径及双架构局部测量见 [VMA 查询与内核内存填充优化](experiments/vma-memory.md)。

### 1.5 LoongArch 用户复制

`components/axcpu/src/arch/loongarch64/user_copy.S` 属于 DEVELOPMENT §4.27 的性能改动：
源、目的地址对齐余数相同时，字节前缀之后使用一对对齐 `ld.d`/`st.d`，成功存储后才提交 8 字节进度；
其他对齐组合和尾部保留字节循环。每条加载与存储继续使用普通 `__ex_table`，保留补页、COW 重试及剩余长度返回。
`os/StarryOS/kernel/src/mm/access.rs` 增加真实保护页及只读页的复制契约测试，
`test-suit/starryos/qemu/system/mm-transition-safety/src/main.c` 扩大既有管道 COW 数据量并检查父进程整页。
修改既有汇编是为了保持原调用方和异常表所有权，未增加符号覆盖或运行时替换路径。
语义证明、系统调用验证及性能数据见 [LoongArch 用户复制机器字优化](experiments/loongarch-user-copy.md)。

## 2. 允许列表的使用

`upstream-touched.txt` 每行一个路径：

- 普通路径表示该文件允许与基线不同；
- 以 `/` 结尾表示**整个目录**都允许新增/改动（例如新增测试用例目录、新驱动 crate）；
- `#` 开头是注释；
- `venuos/` 目录本身不参与检查（脚本已排除）。

新增接缝时同步更新两个文件，并在提交信息里说明为什么必须改上游文件而不是放在 `venuos/`。
删除改动时也要同步移除，脚本会提示"已登记但当前没有差异"的陈旧条目。

## 3. 演进规则

1. **接缝只增不减式收敛**：能通过 `venuos/configs/*.toml` 表达的组合不要写成源码改动。
2. **每个 `fix` 提交独立可 cherry-pick**：不夹带重构；回归测试尽量同提交。
3. **新增驱动优先做成独立 crate**：靠 `model_register!` 自注册，接缝只落在
   `Cargo.toml` 与 `has_pci_endpoint_drivers()` 之类的特征列表上。
4. **上游合并回来时的顺序**：先 rebase 接缝提交（机械冲突），再 rebase `fix` 提交（人工确认），
   最后跑两架构构建 + BuildStorm 冒烟。
5. 如果某处改动被上游以等价形式接纳，把该条从台账和允许列表里删掉，并在提交信息里注明上游 PR。


有界只读预映射候选通过 `starry-kernel/venuos-fault-around` 默认关闭。
`fs/ax-fs-ng/src/file/cache/{mod,mapping}.rs` 批量获取既有邻页 pin，
`fs/ax-fs-ng/src/file/mod.rs` 导出 pin 集合，`file/cache/tests/mapping.rs` 验证 EOF 和生命周期。
`aspace/backend/{mod,cow}.rs` 消费既有 pin，`aspace/mod.rs` 复用普通 deposit 准备，
`aspace/lifecycle.rs` 与 `lifecycle/fault_around.rs` 重新规划并逐页提交邻页。
方案及速度对照口径记录于 `BUILDSTORM-OPTIMIZATION.md` 6.45 节。

邻页批量发布候选通过默认关闭的 `starry-kernel/venuos-fault-around-batch` 启用，
该 feature 依赖原有 8 页候选，构建配置位于 `venuos/configs/`。
`fs/ax-fs-ng/src/file/cache/mapping.rs` 在一次缓存索引锁内验证有界 backing 集合，
`aspace/backend/{mod,cow}.rs` 仅为私有缓存只读页提供批量发布边界。
`aspace/lifecycle/fault_around/{batch,batch/apply}.rs` 在当前页成功后准备邻页，
复用 `MappingSlot`、`PageFaultApplyAttempt`、`MutationGate` 和现有 TLB 回滚协议，
成功的 provider 份额立即解除取消责任，失败份额在 MM 锁外清理。
`lifecycle/fault_around.rs` 保留原逐页对照入口，`backend/cow.rs` 的生命周期回归验证
两个邻页共用一次提交，批次模块补充失效、部分发布与并发 pin 的确定性验证；
缓存集合的 EOF、backing、代际与回调拒绝验证并入 `file/cache/tests/mapping.rs`。
必要的上游改动均属于 DEVELOPMENT §4.18、§4.21 所列接缝，不复制内核或另建页面登记表。

VirtIO 请求粒度实验复用 `drivers/ax-driver/src/virtio/block.rs` 的现有提交与完成边界，
新增 `SIZE_MAX` 协商、64 KiB 策略上限，以及相互一致的块数和 DMA segment 限制。
单队列、单请求在途、IRQ 确认、Flush、完成令牌和复位隔离协议继续由原对象维护。
`test-suit/arceos/rust/src/virtio_block_lifecycle/{mod,fault}.rs` 扩大真实读写长度，
以非扇区对齐的设备限制核对合法请求与超限拒绝，并保留原有方向、协商与复位验证。
`test-suit/arceos/rust/cases/virtio-block-lifecycle/README.md` 同步请求大小与设备限制的验证边界。
这些位置属于 DEVELOPMENT §4.25；设计、替代方案和验证口径见
[virtio-block-grain.md](experiments/virtio-block-grain.md)。

共享缓存索引候选复用 DEVELOPMENT §4.18、§4.21 的缓存与映射接缝。
`file/cache/index.rs` 为既有权威索引提供可睡眠的共享读取，`mod.rs` 保留诊断包装；
`pages.rs` 保持独占脏状态记账与可变条目守卫的任务约束，允许共享查找时不修改 LRU。
`mapping.rs` 的 pin 与 PTE 校验、`update.rs` 的缓存命中复制改用共享守卫；
`page.rs` 保留每帧字节锁，`writeback/{mod,pages}.rs` 在干净缓存上跳过完整扫描。
`file/cache/tests/mapping.rs` 与 Starry `backend/cow.rs` 验证读发布重叠和既有生命周期。
设计、所有权与验证边界见 [CACHE-INDEX.md](CACHE-INDEX.md)，不新增页面镜像或持久格式。

`os/StarryOS/kernel/src/mm/aspace/lifecycle.rs`、`lifecycle/fault_around.rs`、
`lifecycle/fault_around/batch.rs` 与 `backend/{mod,cow}.rs` 属于既有缺页接缝的性能改动：
可选缓存邻页从调用方已有 `MmPin` 重新申请准备期 pin，免除逐页全局注册表查询。
`MmInner::try_pin()` 继续在生命周期门内拒绝退役与计数溢出，普通按 ID 解析端点不变。
设计与实验记录见 [MM-REGISTRY.md](MM-REGISTRY.md)，回归增强既有取消及退役续执行用例。

ELF 装载优化复用 DEVELOPMENT §4.28 的 `mm/loader.rs` 接缝。
动态主程序及解释器的重定位责任由用户态解释器承担，静态 PIE 保留既有内核路径；
独立职责回归位于 `test-suit/starryos/venuos-elf-interpreter/`，经真实 `execve` 与 `execveat`
验证解释器入口可达。设计、缓存锁候选与测量证据见 [MOSSOS-PERFORMANCE.md](MOSSOS-PERFORMANCE.md)。
缓存条目由 Arc 在装载期间保持，LRU 锁只保护查找和填充；私有地址空间映射在锁外进行，
LRU 淘汰与 memtrack 清缓存不撤销已经开始的装载引用。

批量页所有者查重复用 DEVELOPMENT §4.29 的 `aspace/mod.rs` 接缝。
`publish_prepared_pte_owners()` 排序单独收集的键，替代逐项线性 contains；
原始发布顺序和提交前拒绝重复的边界不变，不增加新的页面登记状态。

CPU 基址热路径复用 DEVELOPMENT §4.30 的 `cpu-local/src/thread.rs` 接缝。
`ExecutionContextHeader::cpu_area_base()` 从 `raw_cpu_binding()` 的稳定代际直接取地址；
`cpu_area()` 的 typed 重建、绑定与解绑的原子发布，以及 CPU 安装校验继续由原实现承担。

32 页邻页实验属于 DEVELOPMENT §4.31：`starry-kernel/Cargo.toml` 注册可选宽窗口，
`lifecycle/fault_around.rs` 与 `batch.rs` 统一按所选窗口计算几何与批次上限；
`backend/{mod,cow}.rs`、`cache/mapping.rs` 将位图和借用 backing 集合扩至 32 位/页，
`batch/apply.rs` 更新数量说明。`cache/tests/mapping.rs` 增强既有生命周期证明，
覆盖高位、完整批量发布、EOF、无额外 I/O 和 pin 释放。配置仅新增于 `venuos/configs/`。

批次缓存同步属于 DEVELOPMENT §4.32：`objects.rs` 保留完整单页入口并提供私有数据准备，
`batch/apply.rs` 在 cache backing 守卫与 structure IRQ-save 锁内先清理全部页面，
再同步一次指令缓存，最后安装 PTE。既有 `syscall-test-exec-cache/src/main.c` 扩展 32 页及两类映射，
架构指令和其他映射路径不变；设计及验证范围见 `MOSSOS-PERFORMANCE.md` 第 7 节。

单页条带临界区属于 DEVELOPMENT §4.33：`domain.rs` 的私有闭包入口对单页范围直接取得
既有条带锁，避免固定容量守卫数组构造；`mod.rs` 与 `batch/apply.rs` 的缺页 PTE 更新复用它。
跨页路径、结构锁和 IRQ 恢复协议保持，既有真实内核测试覆盖两条路径及嵌套状态。

匿名自动 THP 试验属于 DEVELOPMENT §4.34：`starry-kernel/Cargo.toml` 提供默认关闭 feature，
`aspace/vma.rs` 是唯一策略选择点，仍尊重进程禁用和 VMA 建议；`backend/cow.rs`
复用并增强既有 PMD 实际发布测试，原 `mm-transition-safety/src/main.c` 检查用户可观察隔离与局部变更。
分配、拆分、失败回退和物理页所有权沿用既有实现，竞赛启用配置只新增到 `venuos/configs/`。

### 1.6 Slab 所有者锁实验

默认关闭的并行字节路径保留所有者回收排他，设计见 [SLAB-PARALLEL.md](SLAB-PARALLEL.md)。

| 路径 | 类别 | 原因 |
| --- | --- | --- |
| `memory/ax-alloc/Cargo.toml`、`memory/ax-alloc/src/buddy_slab.rs` | seam | 可选 owner 序列化的远程发布，字节分配保持上下文排他，增加两目标静态配置。 |
| `os/StarryOS/kernel/Cargo.toml` | seam | 默认关闭特性转发，竞赛配置放在 venuos。 |
| `test-suit/arceos/rust/src/mem/test.rs` | test | 在原跨核释放场景中并行执行 owner 分配、模式校验和回收。 |

### 1.7 Inode 缓存容量实验

新开关只调整现有有界缓存的容量，canonical bytes、失效和写回所有者不变。

| 路径 | 类别 | 原因 |
| --- | --- | --- |
| `fs/rsext4/Cargo.toml`、`fs/rsext4/src/config.rs` | seam | 默认 128 条，可选 4096 条 inode-table entries。 |
| `fs/ax-fs-ng/Cargo.toml`、`os/StarryOS/kernel/Cargo.toml` | seam | 沿现有依赖方向转发可选容量，配置仅放在 venuos。 |

`os/StarryOS/kernel/src/mm/aspace/backend/cow.rs` 共享不可变 file tuple 和名字；热克隆不复制
完整文件描述或分配名字，映射修改仍操作独立 backend 的 start 等字段。见性能记录第 17 节。

第十八轮在既有 backend 接缝共享私有策略枚举，split/shrink 先复制，替代第十七轮内层描述共享；内部 cow/file/linear 回归保留原断言。详见 MOSSOS-PERFORMANCE.md 第 18 节。

撤回记录：并行 slab 和 inode 容量实验没有独立负载收益，相关实现、特性与专用 memtest 改动恢复分支起点；保留历史提交及 MOSSOS-PERFORMANCE.md 中的实验记录。

第二十轮在既有 aspace/mod.rs 与 Cargo 特性接缝尝试有界堆增长预填充；仅 NoMemory 且回滚健康时重试原 lazy 路径，设计及 Linux 驻留差异见 MOSSOS-PERFORMANCE.md 第 21 节。

第二十一轮在已有 objects.rs 接缝为单映射页内联首个 rmap 键，沿用锁外预分配、并发 reservation 和锁外旧存储回收；不增加新的页所有权来源。设计见 MOSSOS-PERFORMANCE.md 第 22 节。

策略共享撤回：恢复第十七轮之前的四个 backend 文件，移除仅用于 Arc 表示的内部测试借用；未形成有效 BuildStorm 收益，证据保留于性能文档第 23 节及历史提交。

第二十二轮重新登记 memory/ax-alloc/src/buddy_slab.rs：原外层排斥 guard 保持到同一使用量锁更新完成；保留全局 heap gate 和所有 per-CPU slab IRQ 锁，无并行远程释放策略。安全证明见 MOSSOS-PERFORMANCE.md 第 24 节。

堆预填充验证：backend/cow.rs 增加真实 prefill→fork→shrink→注入提交失败→lazy 回退→零页与子进程内容隔离的内核回归；原直接 brk 用例保持源代码不变。详见性能文档第 25 节。

无收益候选合并清理：恢复 objects.rs 在单键 rmap 之前的实现；保留已验证的堆回退测试和 allocator 统计 guard 复用。位操作配置撤回，LA/RV 堆配置使用原 ISA。详见性能文档第 26 节。

## 4. 非固定匿名映射对齐偏好

`os/StarryOS/kernel/src/syscall/mm/{mmap,placement}.rs` 复用原空洞搜索，增加可选 THP 对齐
及原基页回退；`kernel/Cargo.toml` 新 feature 默认关闭。固定地址、hint、长度、后端和权限
仍由原 mmap 入口负责；设计、Linux 基准及验证见 `MOSSOS-PERFORMANCE.md` 第 28 节。

## 5. 固定 CPU 的绑定观察

`cpu-local` 的 `pin.rs`、`thread.rs` 与 `register/{mod,riscv}.rs` 在既有不可迁移范围选择
专用基址观察，保留原发布、解绑、普通稳定观察与架构寄存器所有权。私有默认后端沿用原
寄存器读取，只有 RV64 LinuxCurrent 复用已经建立的排斥。无新 ABI 字段；设计见
`MOSSOS-PERFORMANCE.md` 第 29 节，合入前需独立领域审查。

## 6. 六十四页只读窗口

第 18、31、32 项已登记的缓存 mapping、backend 与 fault_around 接缝把窗口位图及批量
上限扩为 64；页索引仍为 u32，默认窗口仍为 8。同步扩展现有缓存最高位及 exec-cache
用例，不新增所有权或回滚边界；设计与功能证据见 `MOSSOS-PERFORMANCE.md` 第 30 节。

## 7. 抢占退出代码布局

`os/arceos/modules/axruntime/src/guard/mod.rs` 仅将既有 PendingPreemption 分支移入冷函数，
保留消费 token 前的 IRQ-return 断言、原 CAS、pending 深度、baton 声明与恢复顺序。
不同时修改抢占算法；设计与执行证据见 `MOSSOS-PERFORMANCE.md` 第 32 节。

## 8. 缓存登记保留实验

`fs/ax-fs-ng/src/file/cache/reclaim.rs` 增加登记路径的可选保留目标，仍使用同一 registry、弱 inode 索引、原双检查和锁外释放；严格 prune 与压力回收不变。两个 Cargo 特征默认关闭，实验配置位于 `venuos/`；设计及生命周期约束见 `MOSSOS-PERFORMANCE.md` 第 33 节。

## 9. 缺页计划条目所有权

第三十八轮启用此设计并独立验证；真实 RV64 252 项、LA64 256 项均通过，但完整编译 836.12 s 未超过第三十三轮 835.98 s，因此已恢复原按值 operation，以下仅保留历史设计。私有 `PageFaultPlan` 持有查询取得的 `VmaEntry` Arc，再借用同一 operation，避免按值克隆整个后端；普通和批量 prepare/apply/cancel 仍使用原 epoch、PTE、VMA 身份及 TLB 事务。涉及文件均在第 18、28 项既有 MM 接缝内，设计与待执行验证见 `MOSSOS-PERFORMANCE.md` 第 34 节。

## 10. 原始 IRQ 保存能力

`components/axcpu/src/interrupt.rs` 在当前架构边界组合统一的 bool 保存结果；RV64/LA64 私有原语分别只改变 SIE/IE，保留 compiler memory clobber。`os/arceos/modules/axruntime/src/thread/runtime_impl.rs` 继续使用同一 0/1 cookie 与原恢复分支，不修改调度 guard、preemption CAS 或硬中断来源。对应架构差异与真实测试计划见 `MOSSOS-PERFORMANCE.md` 第 36 节。

## 11. IRQ 排斥下的 guard 观察

`os/arceos/modules/axruntime/src/guard/mod.rs` 在 enter_lock_preempt 已确认硬件 IRQ 关闭后复用一个 CpuPin，只复制 guard 状态并查询同一 CPU 的 hardirq。原短路逻辑、token 归属与计数算法均保持，局部 unsafe 的无阻塞、无恢复、借用不逃逸证明见 `MOSSOS-PERFORMANCE.md` 第 38 节。


## 12. RISC-V 陷阱处理器距离

`components/axcpu/src/arch/riscv64/trap.S` 与 `trap_tls.S` 仅将保存现场后的 `j riscv_trap_handler` 换成 tail，使用已经保存的 caller-saved 临时寄存器，保留原 ra 与返回路径。修复内联后实际出现的 JAL 重定位越界；复用同一失败的 Starry 内核测试进行红绿验证，并用 ArceOS 默认 TLS IRQ/抢占路径覆盖第二种入口。同步维护 `.agents/skills/arch-platform-porting/references/boot-debugging.md`，不改变全局链接策略。


## 13. bare 内核 slab 临界区

第三十五轮的私有 slab raw 分支、目标条件 ax-cpu 依赖及锁文件条目已撤回，原分配器实现恢复。完整官方编译为 840.55 s，没有超过第三十三轮的 835.98 s；RV64 252 项与 LA64 256 项真实 bare 测试均通过，但功能通过不替代性能收益。设计及冻结证据保留于 `MOSSOS-PERFORMANCE.md` 第 41 节。


## 14. RISC-V CPU 局部偏移的链接保护

两个陷阱汇编入口使用绝对符号表达 tp/t0 内的字段偏移，不能把它们当作零页地址。用局部 `.option norelax` 保留指定基址，避免启用链接松弛后第一次定时器 IRQ 即写入地址 0x10 并递归异常；现场与返回协议不变，默认 no-relax 策略不变。修复和真实红绿证据见 `MOSSOS-PERFORMANCE.md` 第 45 节，并同步架构调试参考。


## 15. CPU 局部 guard 的 IRQ 保存

第四十一轮功能验证全部通过，但编译 843.44 s 没有独立收益，两个实现文件已逐字恢复到实验前；以下保留历史设计。

`os/arceos/modules/axruntime/src/guard/mod.rs` 的两个既有入口使用同一 ax-cpu IRQ 保存能力，删除独立读取后再关闭的组合。LoongArch 私有后端先以带 compiler memory clobber 的 CRMD 读取识别已关闭状态，只有原先开启才执行既有原子交换；交换仍返回其实际旧值。没有新 cookie、所有权状态、CAS 或恢复协议，设计和真实测试记录见 `MOSSOS-PERFORMANCE.md` 第 47 节。


## 16. 冷文件映射的可选预读

第 54 项接缝在现有 CachedFile/PendingFills 上准备有界冷窗口，默认关闭的 Starry 特征只对允许预读的未锁定只读私有 VMA 启用。新私有 ReadFaultWindow 承载同一 VMA 快照事实；FS 预取失败后仍调用原需求 pin，原 MM 发布、权限和失效机制不变。功能与资源失败证明位于现有缓存 mapping 测试模块，设计及待执行真实验证见 `MOSSOS-PERFORMANCE.md` 第 48 节。


## 17. 有界请求的更宽硬件失效

第 55 项接缝只在 flush_tlb_requests 的硬件动作选择上使用现有 flush_tlb_all_on_cpus，保持同一 live_targets 和所有同步错误传播，不修改 TlbRequest 范围、epoch、确认或隔离帧退休规则。多段或大于 4 KiB 请求的全量失效覆盖原义务的超集；额外 TLB 重填可能使性能变差，必须单独测量。设计及验证见 `MOSSOS-PERFORMANCE.md` 第 49 节。


## 18. 冷缺页预取预算

第 54 项接缝只缩小 `prefetch_mapped_read_window` 的可选读取子窗口为 8 页，更新既有完整功能测试的精确窗口预期，保留全部资源、I/O 失败回退和 EOF 断言。MM 掩码和所有权协议不变，独立组合配置在 venuos，见 `MOSSOS-PERFORMANCE.md` 第 50 节。


## 19. Rust 堆统计原子化

第 41 项接缝只把 RustHeap 统计从每次 raw 锁更新改为一个原子权威，包括公开页面入口传入 RustHeap 的情况；其他种类仍在原锁下更新。usages 快照保留其他种类的锁直到原子读取完成，页面更新借用已有 context guard，heap gate、slab IRQ 锁和后端所有权完全不变，设计与待执行验证见 `MOSSOS-PERFORMANCE.md` 第 51 节。


## 20. 同步上下文配对入口

第 56 项接缝在原 ContextOperations 增加可选配对获取，迁移 native provider 与已有协议测试的两处初始化；两个协议测试迁入 ax-runtime 集成测试，链接现有 host-test provider，不新造 TaskRuntime。ArceOS 用原生 IRQ 保存的旧位消除重复读取，PendingLocalIrq 负责部分获取回滚；旧位开启仍须取得 preemption token，关闭时复用原 owner/hardirq 谓词，退出及锁算法不变。原 fallback 和 host-test/test 路径保留，设计与待执行真实证明见 `MOSSOS-PERFORMANCE.md` 第 52 节。


## 21. 无收益候选的撤回

第 41、54、55 项接缝在第四十九轮精确恢复统计原子、冷预读和更宽 TLB 实验之前的源码，删除只服务这些候选的配置和专属用例，保留原有全部发布、失败及资源断言。配对上下文与已有性能路径不在恢复范围，引用和逐文件摘要见 `MOSSOS-PERFORMANCE.md` 第 56 节。


## 22. 同步 bridge 定向内联

第 57 项接缝只给既有 context、spin 和 rwlock 完整事务添加编译属性，保留同一操作表、RAII 回滚、锁字和退出路径，不更换运行时或增加平台实现，设计与待执行对照见 `MOSSOS-PERFORMANCE.md` 第 57 节。


## 23. 符号归档调试契约

第 58 项接缝同步维护 boot-debugging.md：单独 starry build 不保证刷新 cpio，竞赛 freeze 通过稳定项目 image pack-initramfs 从冻结符号重建并校验实际内容。该修改只记录已经完成的工具修复与回归证据，不改变平台或内核运行路径，见 `MOSSOS-PERFORMANCE.md` 第 54 节。


## 24. COW 索引相同区间复用

第 59 项接缝在同大小区间的失效节点中原位换 owner，避免 delete/insert 两次 AVL 重平衡；节点范围和树结构不变，旧 owner 保留在 reservation 到锁外销毁。不同大小区间仍走完整重叠验证和原回收，保留 stale reservation 与 live owner 拒绝，见 `MOSSOS-PERFORMANCE.md` 第 59 节。


## 25. 同步候选恢复

第 56、57 项接缝在第五十三轮恢复原生产协议和内联边界，删除新增可选配对字段及 native provider 路径；原 opaque token 测试保留在现有 provider 所属集成测试中。改动边界和开发计时依据见 `MOSSOS-PERFORMANCE.md` 第 60 节。


## 26. 小块匿名 mmap 可选预填充

第 60 项接缝复用 MappingPublication 和分类映射事务，在默认关闭特征下尝试小块匿名 RW 预填充；只对完整回滚的未发布 NoMemory 恢复原 lazy 请求。显式 population、固定/共享/栈/文件策略和已发布 TLB 结果保留。使用原 cow.rs 中真实 axtest 验证回退和强制请求失败，设计见 `MOSSOS-PERFORMANCE.md` 第 61 节。


## 27. 单区间快照临时分配

第 61 项接缝只在多个 range 时更新原 seen BTreeSet；单区间迭代的前驱和内部范围键严格不相交，输出 fingerprints、resident 及排序不变。既有多区间路径完整保留，见 `MOSSOS-PERFORMANCE.md` 第 63 节。


## 28. COW 复用原查找

第 59 项接缝把同区间复用移动到原重叠/stale 验证后的精确键查找处，避免新插入额外遍历。拒绝顺序与树所有权保持原义；完整行为回归留到同批候选验证，见 `MOSSOS-PERFORMANCE.md` 第 64 节。


## 29. 中等匿名映射预填充上限

第 60 项接缝增加依赖原预填充特征的默认关闭 wide，既有配置保持 128 KiB，新配置仅把同一政策上限变为 1 MiB；小于 THP 最小尺寸，分类回退和所有排除条件保持。动机、稀疏访问与 RSS 风险、测量边界见 `MOSSOS-PERFORMANCE.md` 第 65 节。


## 30. 堆增长预填充上限

第 39 项 heap prefault 接缝增加默认关闭 wide，依赖原特征并把同一可选事务上限设为 1 MiB，原 256 KiB 不变。分类失败、精确 break 和父子内容规则完全复用，历史 RLIMIT_DATA 缺口仍保留说明；参数实验与验证见 `MOSSOS-PERFORMANCE.md` 第 66 节。


## 31. 匿名映射带尾页对齐

第 42 项接缝增加默认关闭的 aligned-tail，依赖原对齐特征，仅放宽该政策的长度门禁到至少 2 MiB；旧整数倍策略保持。现有空洞搜索、精确长度、边界和缺页所有权不改，设计与验证见 `MOSSOS-PERFORMANCE.md` 第 67 节。


## 32. 对齐查询跨度

第 42 项接缝的 mmap 放置回调只把传给 find_free_area 的搜索跨度向上取整，以满足底层 size/alignment 契约；实际映射仍为原长度。取整失败和较大空洞不可用保留 4 KiB 回退，不扩大 VMA/PTE/RSS。设计与前序未生效观测见 `MOSSOS-PERFORMANCE.md` 第 68 节。


## 33. 原协议同步内联对照

第 57 项接缝仅在恢复的原上下文协议上再次对照八个完整事务的编译属性，不恢复配对操作表或新 provider。源代码语义与退出次序不变，独立对照和验证见 `MOSSOS-PERFORMANCE.md` 第 69 节。


## 34. 连续堆扩展的既有事务复用

`aspace/mod.rs` 分出原扩展分类结果，既有调用包装保持原返回；默认关闭政策只扩展兼容 `[heap]` 后缀。`backend/{mod,cow}.rs` 将既有基本页匿名命名判断推广为显式 name 参数，原 mmap 继续传空名；真实堆回归增加连续增长、未发布失败、收缩和 COW 观察。设计见 `MOSSOS-PERFORMANCE.md` 第 71 节。


## 35. 同权限 mprotect 的受保护返回

`aspace/mod.rs` 在既有最大权限检查中核对覆盖和当前/报告权限；默认关闭特征只允许无 pending TLB、无修复状态的完整同权限范围直接返回。`backend/cow.rs` 增强原保护事务回滚与 COW 行为证明。Cargo 接线沿用既有接缝，设计、Linux 依据与失败边界见 `MOSSOS-PERFORMANCE.md` 第 72 节。


## 36. COW 新区间免重复树查询

`aspace/backend/cow/page_index.rs` 在索引锁内保留首次是否重叠的结果，仅对无重叠的新区间跳过必空的 exact 与重复 overlap 查询；原验证、错误顺序、插入、prune 和锁外退休均不变。沿用既有 COW 索引真实内核回归，设计及不变量见 `MOSSOS-PERFORMANCE.md` 第 73 节。


## 37. 缺页计划的定向内联

`aspace/{mod,lifecycle}.rs` 的五个既有计划、准备及解析私有函数标记 `inline(always)`，仅为编译器提供消除实际诊断中大型结构传递的机会；函数体、所有权和失败协议不变。沿用现有内核与真实系统回归，动机、尺寸风险和保留条件见 `MOSSOS-PERFORMANCE.md` 第 74 节。


## 38. 无 flock 状态时省去关闭扫描

`kernel/src/file/mod.rs` 在默认关闭特征下，把原全局最后 FD 检查交给 `kernel/src/syscall/fs/lock.rs` 的 StatePin 边界延后求值；状态不存在时直接完成原空操作，有状态时仍执行原判断和释放。`syscall/fs/mod.rs` 与 `syscall/mod.rs` 仅作 crate-private 重新导出，公共释放签名、POSIX 清理、实际 drop 和唤醒顺序不变。设计、并发边界和真实测试选择见 `MOSSOS-PERFORMANCE.md` 第 75 节。


## 39. VMA 完整保护更新的路径复制

`kernel/src/mm/aspace/vma.rs` 为同边界 entry 提供私有 payload 路径替换，节点聚合量仍由原构造器重算并保留原邻接合并；复用片段坐标准备减少保护 body 的临时 Arc 和克隆。增强既有保护 successor 的完整范围与旧快照证明，设计及验证见 `MOSSOS-PERFORMANCE.md` 第 77 节。

## 40. AVL 平衡最终节点构造

`os/StarryOS/kernel/src/mm/aspace/vma.rs` 的私有 `rebalance` 消费准备好的 entry/左右子树，直接构造与原算法相同的最终单旋或双旋树，省去旋转前临时 Arc 节点。所有最终节点仍由原构造器计算 gap、长度、锁定页数和 MappingId 聚合。旧根不可变、事务和公开接口不变，设计及实际验证记录见 `MOSSOS-PERFORMANCE.md` 第 78 节。

## 41. 短期 VMA 借用与无合并区间

`os/StarryOS/kernel/src/mm/aspace/{vma,mod}.rs` 把原查找下降集中为私有借用入口，拥有型接口保持不变；缺页计划只在原 MM 锁内借用快照，跨阶段仍复制原 operation 所有者。相邻合并仅在原列表必然为单项且无可合并后项时提前返回，其他情况继续旧流程。设计、验证取舍与边界见 `MOSSOS-PERFORMANCE.md` 第 79 节。

## 42. 单 VMA 写能力检查临时分配

`os/StarryOS/kernel/src/mm/aspace/mod.rs` 对已证明完整单 VMA 覆盖的非空区间借用原 operation 执行能力检查，仅为实际共享文件 lease 准备输出列表。跨 VMA/空洞/空范围继续原流程；seal、最大权限和 protect 事务不变。真实私有 COW/共享 memfd 输入及 Linux 基线差异在实现前保存，设计和验证见 `MOSSOS-PERFORMANCE.md` 第 80 节。

## 43. 已关闭 IRQ 的重复写入

`os/arceos/modules/axruntime/src/guard/mod.rs::enter_irq` 在原状态读取已证明关闭 IRQ 时用 compiler fence 保持原编译器边界，省去重复的硬件状态写入；开启时仍调用原 disable，原 guard 状态与恢复协议不变。没有新增 unsafe 或共享状态，设计和真实双架构验证见 `MOSSOS-PERFORMANCE.md` 第 81 节。

## 44. 原缓存工作集参数扩展

`fs/ax-fs-ng/src/file/cache/reclaim.rs` 在默认关闭 wide 特征下选择 512 的登记前清理保留目标，原 128 和零目标不变。`fs/ax-fs-ng/Cargo.toml` 与 `os/StarryOS/kernel/Cargo.toml` 单调接线，复用原登记表和全部回收/持久性流程，不引入新的状态所有者。设计、通用证明与实际筛选见 `MOSSOS-PERFORMANCE.md` 第 83 节。

## 45. 撤回未获收益的 VMA 建树实验

第七十七轮恢复 `os/StarryOS/kernel/src/mm/aspace/vma.rs` 中第 39、40 节实验前的 fragment/完整保护更新和 AVL 构造路径，保留第 41 节短期借用与无合并检查及通用保护回归。两项生产优化的完整测量未证明收益，历史说明仅作为实验记录，实际恢复与验证见 `MOSSOS-PERFORMANCE.md` 第 84 节。

## 46. 恢复原 IRQ 入口

第七十八轮恢复 `os/arceos/modules/axruntime/src/guard/mod.rs::enter_irq` 在第 43 节实验前的全部原实现。真实双架构功能曾通过，但完整开发筛选没有支持保留条件写入，不将功能通过当成性能收益。当前组合及验证见 `MOSSOS-PERFORMANCE.md` 第 85 节。

## 47. 独占匿名保护候选与先行证明

`os/StarryOS/kernel/Cargo.toml` 声明默认关闭保护候选，`backend/cow.rs` 增强既有真实 COW/零页/回滚用例；生产接入限制在 `aspace/mod.rs` 的原保护事务和 `backend/cow.rs` 已有页面身份查询边界，不引入新所有者。先观察旧实现的新断言失败，候选约束与后续实现/验证见 `MOSSOS-PERFORMANCE.md` 第 86 节。

## 48. 新开放匿名区间的可选驻留

`os/StarryOS/kernel/Cargo.toml` 声明默认关闭的保护后预填充候选，复用 `mm/aspace/mod.rs` 的原 population 与保护事务，`backend/cow.rs` 在既有可选填充用例内先证明旧实现缺口。默认不改变行为，设计与红绿证据见 `MOSSOS-PERFORMANCE.md` 第 87 节。

## 49. 新开放匿名区间共用保护发布

`os/StarryOS/kernel/Cargo.toml` 为默认关闭的 batch 策略接线，`mm/aspace/mod.rs` 仅对已验证 fresh 范围复用原 population materialization 和完整 mapping 回滚，将其图 delta 交给原保护 receipt；原独立 population 配置保留。门禁、失败、复用证明与性能筛选见 `MOSSOS-PERFORMANCE.md` 第 88 节。

## 50. VMA 私有 successor 节点复用

`os/StarryOS/kernel/src/mm/aspace/vma.rs` 的权限与邻近合并使用私有 consuming 接口，在默认关闭策略下由安全 Arc 按需复制共享节点、复用独占中间节点；原旋转与聚合公式保持单一来源。`aspace/mod.rs` 仅延后无实际用途的 pending 查询并跳过空叶写恢复。默认开关、旧根通用证明与测量见 `MOSSOS-PERFORMANCE.md` 第 89 节。

## 51. 邻近合并的输入所有权

`os/StarryOS/kernel/src/mm/aspace/vma.rs` 直接消耗合并输入的未发布 map，省去其额外根克隆；片段 components 先准备最终 body 再分配 Arc。`aspace/mod.rs` 只把候选 pending 查询延后到有效 VMA 条件成立之后。原快照、页所有权、AVL 和 receipt 不变，设计与复用证明见 `MOSSOS-PERFORMANCE.md` 第 90 节。

## 52. 空保护区间的新映射发布协议

`os/StarryOS/kernel/Cargo.toml` 接线默认关闭 fresh-PTE 策略，`mm/aspace/backend/cow.rs` 增强原可选填充的非零CPU footprint/普通resident保护证明；后续生产只在原 `aspace/mod.rs` 严格空区间边界复用已有前置条件与receipt。没有平台或本地刷新改动，设计见 `MOSSOS-PERFORMANCE.md` 第 91 节。

第85轮生产准备撤回第51节的fragment_components/body临时构造，恢复83对应实现；第51节的consuming合并输入与延后pending检查独立保留，完整未测与局部反向证据见`MOSSOS-PERFORMANCE.md`第90节末。


## 53. 单源保护的片段构造

`os/StarryOS/kernel/src/mm/aspace/vma.rs` 对已证明单entry覆盖的保护省去临时列表，跨entry仍复用原coverage与收集；原body片段直接分配最终权限Arc。沿用已登记VMA接缝，不增加路径、公开接口或页所有者，失败与旧root边界见`MOSSOS-PERFORMANCE.md`第92节。


## 54. 单源保护操作的拥有型快路

`os/StarryOS/kernel/src/mm/aspace/mod.rs` 仅在已证明非空单entry覆盖时使用原拥有型operation，省去保护操作列表及其两次遍历；原验证、backend、successor发布和跨entry流程不变。沿用已登记保护接缝，设计与必要证明见`MOSSOS-PERFORMANCE.md`第93节。


## 55. 单源保护条目的稳定所有权

`os/StarryOS/kernel/src/mm/aspace/mod.rs` 将单源临时operation改为原拥有型entry Arc，并在其生命周期内借用operation；原MM锁、backend及全部发布/失败路径保持，多源原列表不变。接缝沿用第54节，局部退化与新所有权证明见`MOSSOS-PERFORMANCE.md`第94节。


## 56. 撤回未获局部收益的操作快路

`os/StarryOS/kernel/src/mm/aspace/mod.rs` 恢复第54、55节之前的原操作列表，与86源码 `7aa5a17` 完全相同；第53节VMA片段构造保持。未把功能通过当成收益，局部相邻对照、未启动的87/88完整计时及复测边界见`MOSSOS-PERFORMANCE.md`第95节。


## 57. 已证明空匿名保护的元数据路径

`os/StarryOS/kernel/src/mm/aspace/mod.rs` 仅在原fresh-PTE完整门禁和空叶/无拆分证明下直接复用原VMA successor准备与替换；省去Cow空on_protect及重复空叶扫描。原所有者、population、完整rollback和fresh发布协议不变，默认策略及一般保护路径保持；沿用原接缝，证明与真实性能淘汰记录见`MOSSOS-PERFORMANCE.md`第96节。


## 58. 前台锁回归强制持锁者停放

`os/StarryOS/kernel/src/pseudofs/dev/tty/terminal/job_axtest.rs` 只调整已有axtest的争用驱动：持锁者join有界观察任务而真实停放，观察到原读取者Blocked才打开组锁。原所有断言、原两秒故障界限与生产实现保持；源码模块仅在`cfg(all(test, axtest))`编译。原用例两次同一二进制失败及复现原理见`MOSSOS-PERFORMANCE.md`第97节。


## 59. 保护片段在插入前合并左邻

`os/StarryOS/kernel/src/mm/aspace/vma.rs` 的私有权限successor在原兼容谓词成立时，使用原merge_through及左operation先合并再插入，避免新增body树entry后马上删除。原VmaId次序、普通最终coalescer、AVL和共享旧根保持，沿用已登记VMA接缝；设计与通用证明见`MOSSOS-PERFORMANCE.md`第98节。


## 60. 合并保护片段直接形成最终所有者

`os/StarryOS/kernel/src/mm/aspace/vma.rs` 以原snapshot/operation片段验证和原合并规则直接构造最终薄Arc，返回小型合并状态；无前驱候选保持原helper，零源偏移跳过数学上不可能的合并查询。旧root、VmaId/字段、最终coalescer和AVL不变，沿用原接缝；91局部淘汰与92证明见`MOSSOS-PERFORMANCE.md`第99节。

## 61. 单页发布与填充回执复用

`os/StarryOS/kernel/src/mm/aspace/mod.rs` 的单owner批次与原fault共用完整prepare/apply，省去不需要的批次Vec；严格fresh保护用实际 `PteOwnerPublication` 增量形成原receipt，保留完整所有者preimage和回滚。`backend/cow.rs` 原可选填充用例增强receipt与真实slot/RSS的一致性断言；沿用已登记MM接缝，92配对落后和93设计见`MOSSOS-PERFORMANCE.md`第100节。

## 62. 原条目与空所有者前像复用

`os/StarryOS/kernel/src/mm/aspace/mod.rs` 的populate借用已有独立entry Arc中的operation；严格fresh保护按已有空叶/slot/swap/无拆分证明构造原完整MappingPreimage，分别保留NONE和RW根/统计，并省去必为空的memfd查询。非fresh capture、页所有者及全部回滚/失效边界不变，沿用原接缝；93开发筛查取舍与94证明见`MOSSOS-PERFORMANCE.md`第101节。

## 63. 撤回未获完整收益的发布试验

`os/StarryOS/kernel/src/mm/aspace/mod.rs` 逐字恢复b03b67f，撤回第61、62节生产试验；`backend/cow.rs` 的六条receipt一致性断言保留。其余生产源码和配置与选定92冻结来源相同，不给旧产物另标来源。局部收益与完整筛查分歧、全部不利样本保留和进一步配对的判定口径见 `MOSSOS-PERFORMANCE.md` 第102节。

## 64. RV64 本地定时比较器

`components/axcpu/src/arch/riscv64/{capability,local_state,timer}.rs` 复用原保留 CSR 的探测向量，每核检测 `stimecmp` 的实际可访问性并存入原 CPU 架构保留区。`platforms/someboot/src/arch/riscv64/mod.rs` 在本地 IRQ 排除下优先写比较器，不支持时保留 SBI；截止时间、停止值和原来源控制不变。设计、功能证明和分离的计时/计数见 `TIMER-SSTC.md`。本地实验提交保留候选；计时未测出稳定收益，选定生产冻结基线不变。

`.agents/skills/arch-platform-porting/SKILL.md` 同步记录逐核探测、寄存器保留以及 Sstc/SBI 双路径验证约束。

## 65. RV64 新 PTE 可见性

`platforms/someboot/src/fdt/{mod,riscv_isa}.rs` 增加对启动选中 hart 的 Svvptc 声明解析与完整集合测试。启动接入复用 `smp/{mod,cpu_iter}.rs` 的同一固件来源，RV64 架构边界向 `ax_cpu::mmu` 发布全机交集；CPU `mmu.rs` 与 `arch/riscv64/{mmu,asm}.rs` 增加只针对新 PTE 的缺页更新入口；`aspace/lifecycle.rs` 与 `lifecycle/fault_around/batch.rs` 仅在缺失前像重新校验并成功安装后使用，原更新入口、默认及未知能力维持原行为。不得省略通用映射、权限变更或退休协议。设计、验证及性能记录位于 `SVVPTC.md`，`.agents/skills/arch-platform-porting/SKILL.md` 同步交接契约。

## 66. RV64 未安装子页表的映射失效

`os/StarryOS/kernel/src/mm/aspace/backend/cow.rs` 在默认关闭的 `venuos-fork-defer-flush` 下，仅对 RV64 从未安装的 COW 子页表使用既有 `MapConfig::flush=false`。限定在既有 fork 构建调用链，沿用首次安装传入 ASID 的失效；父权限发布、所有者登记、回滚及退休不变。Cargo feature 接线沿用既有接缝，路径已在 `upstream-touched.txt` 登记。设计、审查边界及验证见 `FORK-PTE-FLUSH-20261129.md`。

## 67. Venuos 调优模拟器约定

`AGENTS.md` 的 Venuos 分支约束与 `.agents/skills/arch-platform-porting/SKILL.md` 同步 STLBPS 修复版默认调优环境，以及显式切回比赛版的阶段回归规则。沿用已登记路径，不修改上游启动实现、平台契约或其他项目的默认模拟器；环境与启动入口改动均位于 `venuos/`。性能证据见 `BUILDSTORM-STLB-20261130.md`，安装与选择见 `ENVIRONMENT.md` 第 4.3 节。

## 68. 文件页单发布者存储

`os/StarryOS/kernel/src/mm/aspace/backend/file.rs` 用私有 `PublicationPins` 内联保存单个待发布 pin，出现多个在途发布者时再分配原可增长 Vec。保留原锁、pin 持有期、LIFO 消费、页面和 epoch 重验、rmap、PTE、回滚及退休协议；增长失败在取出原 pin 之前返回。新路径登记于 `upstream-touched.txt`，较大索引条目的代价和双架构专项证据见 `FAULT-PUBLICATION-20261130.md`。

LA64 同权限保护仅在 `venuos/` 新配置中启用已有 `venuos-mprotect-unchanged`，没有追加上游保护实现，见 `LA64-MPROTECT-20261130.md`。

## 69. 异页缺页准备结果复用

`mm/aspace/mod.rs` 在 MM mutex 内记录连续完成的普通 4 KiB 空叶安装，`backend/mod.rs` 标识可在安装点确认 backing 的候选。`lifecycle/fault_around/batch/apply.rs` 复用相同的校验和发布入口；`lifecycle.rs` 的现有真实 MM 测试固定两份计划的交错，并覆盖撤权后恢复原权限的情况。四个文件均在路径清单内。范围与验收见 [同一地址空间的缺页并发](FAULT-CONCURRENCY-20261201.md)。

## 70. 缺页读取已提交的 VMA 根

`mm/aspace/lifecycle.rs` 在注册 MM 时建立已提交根的读取入口，缺页读者取得快照后可与其他读者并行查找地址。`mod.rs` 将 VMA 提交与纯 PTE 提交区分，权限、范围、策略、子进程映射和退休事务在发布成功后替换根。`advice.rs` 的 fork 清零策略使用同一发布点。读者在 MM 锁内核对根的身份，安装时仍须通过现有的 PTE 和权限校验。验收见[同一地址空间的缺页并发](FAULT-CONCURRENCY-20261201.md)。

## 71. 共享地址空间中的异页安装

`memory/page-table-generic/src/table.rs` 增加按单个描述符安装和撤回已有空叶项的 deposit 操作，`tests/huge_split.rs` 检查过期 deposit。`mm/aspace/lifecycle/leaf.rs` 管理安装者和结构写者，`aspace/{mod,objects,lifecycle}.rs` 管理 slot、反向映射、回执与回退。`entry.rs`、`mm/access.rs`、`syscall/task/execve.rs`、`task/{mod,ops,process_memory,futex}.rs`、`pseudofs/usbfs/mod.rs`、`aspace/backend/cow.rs` 和 `lifecycle/lazy_reclaim_axtest.rs` 将共享 MM 的建立、访问和测试迁入同一同步入口。[安装边界与测试](FAULT-CONCURRENCY-20261201.md#61-安装与撤回)

## 72. 私有可写文件映射的读窗口

Starry 的 `Cargo.toml`、`mm/aspace/{vma.rs,backend/{mod,cow}.rs,lifecycle/fault_around.rs,lifecycle/fault_around/batch.rs}` 接入单独启用的读邻页策略。新配置与原调优配置可分别构建，便于比较逐页安装与缓存预装。[私有文件读窗口](FAULT-CONCURRENCY-20261201.md#62-私有文件读窗口)

## 73. 私有只读文件映射的邻页选择

每隔 128 KiB 读一次时，原 32 页窗口可能为一次 4 KiB 页访问安装整窗。默认关闭的 `starry-kernel/venuos-fault-around-adaptive` 候选保留原窗口大小，只改变私有只读、无执行权限的文件映射何时可以使用邻页。选定构建配置追加该 feature 即可比较，去掉该项即恢复原策略。[原负载与测量](FILE-READ-PROBES-20261130.md)

`fault_around_window` 在已有地址空间锁内读取 `VmaAdvicePolicy`。顺序建议沿用原窗口，随机建议只处理需求页。普通建议检查同一 VMA、同一对齐窗口内紧邻地址的映射槽，要求映射身份匹配、槽已发布且驻留类型为文件页。每个新窗口独立判断，前一窗口预装的尾页不会让后续每隔 32 页的访问误触发批量安装。此判定借用 `perf/fault-concurrency-20261201` 的邻页思路，把证据限制在当前窗口；现有映射槽和 VMA 提供所需状态，免于分配访问历史或新增锁。邻页仍走原缺页准备、权限及 EOF 校验、发布与竞争取消路径。

普通连续扫描每个新窗口可能增加一次需求缺页，以此换取稀疏访问的低开销。专项验收比较 `private_ro_sparse_first` 和 `private_ro_first`，目标分别为耗时减少至少 50% 和退化至多 5%。接缝沿用 `DEVELOPMENT.md` 第 4 节第 18、31 项及已有台账中的 `kernel/Cargo.toml`、`aspace/vma.rs`、`aspace/lifecycle/fault_around.rs`；针对现有映射槽与文件页的测试接缝为 `aspace/lifecycle/fault_around/batch.rs` 和 `aspace/backend/cow.rs`。

两项读窗口同时启用时，私有可写映射沿用第 72 节的密度判定，可以使用相邻窗口已发布的文件页；私有只读映射按本节规则在当前窗口内取证。双架构的具名 Clippy 配置和缺页内核用例覆盖这一组合。

## 74. 初始进程的用户进程数限制

`task/resources.rs::initial_nproc_limit` 复用启动分配器的空闲物理内存区间和 StarryOS 创建用户线程时配置的内核栈大小。总栈预算取内存的八分之一，线程数限制到 20 至 `FUTEX_TID_MASK`，再取一半作为初始软、硬上限。两个比赛架构的内核栈均为 256 KiB。该数值用于资源限制查询；按真实 UID 统计线程并在创建时执行配额是独立的实现工作。[Linux 6.12 初始化规则](https://github.com/torvalds/linux/blob/v6.12/kernel/fork.c#L1001)

`entry.rs` 在首个进程发布前设置初值。普通 `clone` 在调用者的资源限制写锁下读取 `RLIMIT_NPROC` 软、硬限值，并在发布子进程前设置其独立副本；同组线程共享同一个进程的资源限制表，`exec` 保留该表。已有 `syscall-test-prlimit64` 用例核对初始查询、子进程继承及显式零经 `exec` 后的结果。变更路径见开发规范第 4 节第 81 项。

## 75. 热文件短读的临时缓冲区

`CachedFile::read_at` 对有效长度至多 256 字节的读请求在栈上暂存当前页的字节。保持源页解锁后才调用用户目标的写接口，同一份快照会完整消费后才读取下一页。测试沿用真实缓存与可重入的短写目标，核对跨页读到 EOF 的内容和页分配次数。

## rsext4 结构化 inode 读取

`get_inode_by_num` 从原有 inode 表缓存返回已解析的 inode。`get_inode_record` 仍复制完整磁盘记录供扩展字段、校验和等调用者使用。两条路径共享原有位置计算、缓存访问与失败处理。时间采样、挂载选项、元数据写入和 journal 提交逻辑均沿用原路径。
