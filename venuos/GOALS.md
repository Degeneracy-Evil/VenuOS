# Venuos 开发目标

本文记录竞赛目标、当前起点、里程碑与验收口径。基线提交与验证见
[BASELINE.md](BASELINE.md)，环境见 [ENVIRONMENT.md](ENVIRONMENT.md)。

## 1. 赛题目标

### 1.1 计分任务

| 任务 | 内容 | 我们的对策 |
| --- | --- | --- |
| BuildStorm | 在 QEMU 上的自研内核里，**离线从源码全量编译 `arceos-helloworld`**，按编译耗时计分：成功是门槛，加速分相对同一评测机的 Linux 基线 `B` 计算 | 直接以本项目自带的 `cargo xtask arceos build -p arceos-helloworld` 为被测负载，内核侧优化缺页、页缓存、文件系统 I/O 与多核并行度 |
| CAgent（glibc / musl） | 在自研内核上跑官方测试套件 | 复用 StarryOS 现有的 LTP / test-suit 兼容性成果，优先修高频失败项 |
| 工具链与命令 | 竞赛镜像中的 `gcc`、`rustc`、`vim`、`git` 等必须是官方 Linux 二进制，由内核直接执行 | 使用官方 ext4 镜像作为根文件系统底座，只注入我们自己的内核/测试辅助文件，不用自研包装程序替代官方二进制 |

参考依据：上一届第一、第二名（`~/T202610617999569-3165` 即 MossOS、`~/evilos`）的公开材料。
MossOS 的 BuildStorm 报告写明计时窗口只包含 `cargo xtask arceos build -p arceos-helloworld`，
工具链与 minibuild 校验不计分；其决赛 QEMU 配置为 RISC-V64 8 核 8 GiB、LoongArch64 12 核 8 GiB；
最终两侧 BuildStorm 均为 180 分，本地口放下编译耗时从 993.08 s 降到 354.27 s（Linux 基线 413.31 s）。
这说明本题的分数差距几乎全部来自"内核在重文件 I/O + 多进程编译负载下能否并行起来"。

### 1.2 目标平台

| 平台 | 配置 | 说明 |
| --- | --- | --- |
| QEMU `virt` RISC-V64 | 8 vCPU / 8 GiB | 必做，主战场；官方镜像下已实测，见 BUILDSTORM §5.2 |
| QEMU `virt` LoongArch64 | 12 vCPU / 8 GiB | 必做，LoongArch 走动态平台 + UEFI 路径（`qemu-loongarch64.toml` 中 `uefi = true`） |
| QEMU `virt` AArch64 / x86_64 | — | 仅用于对照与快速回归，不作为提交目标 |

现有 QEMU 配置默认是 512 MiB 内存、默认核数（见 `os/StarryOS/configs/qemu/qemu-riscv64.toml`），
与赛题配置不同。**第一件要新增的东西就是赛题口径的 QEMU 配置**，不能让性能数据建立在默认配置上。

## 2. 起点能力盘点

这一节是"我们直接从 StarryOS 起步"的底气所在，路径都指向本仓库现成实现。

| 能力 | 位置 | 现状 |
| --- | --- | --- |
| 统一构建/运行/测试入口 | `xtask/`、`scripts/axbuild/` | `cargo xtask starry build/qemu/rootfs/test/app/perf` 均可用；BuildStorm 的被测命令 `cargo xtask arceos build -p arceos-helloworld` 本身就在这套工具里 |
| 内核内自编译先例 | `apps/starry/selfhost/selfhost-full-kernel`、`docs/docs/build/starry/self-compilation.md` | 已有在 StarryOS 内用 cargo 编译 StarryOS 自身的完整流程（x86_64 + KVM、两个 cargo job、`SELF_COMPILE_SUCCESS` 标记）。**当前只覆盖 x86_64**，RISC-V 侧入口会拒绝，需要按赛题平台重新适配 |
| 托管 Alpine 根文件系统 | `scripts/axbuild/src/starry/rootfs.rs`、`starry/apk.rs` | 默认拉取 tgosimages 的 `rootfs-<arch>-alpine.img`（Alpine 3.23.6），会自动改写 `/etc/apk/repositories` 与 `resolv.conf`；`apk` 可用，因此 guest 内装 `gcc`/`llvm`/`python3`/`bcc` 可行 |
| guest 内 gcc / LLVM | `apps/starry/gcc/`、`apps/starry/llvm22/` | 已有 app 在 guest 里 `apk add gcc musl-dev binutils` 并真实编译运行；LLVM 22 工具链有精确断言用例集。可作为"guest 工具链可用"的现成证据 |
| eBPF 运行时 | `os/StarryOS/kernel/src/ebpf/`（`sys_bpf` 分发）、`kernel/src/perf/` | 支持 `BPF_MAP_CREATE`、`BPF_PROG_LOAD`、`BPF_RAW_TRACEPOINT_OPEN`、`BPF_MAP_{UPDATE,LOOKUP,DELETE,GET_NEXT_KEY,FREEZE,LOOKUP_AND_DELETE}_ELEM`；执行引擎为 `rbpf::EbpfVmRaw`（`kernel/src/perf/bpf.rs`）：仅 x86_64 打开 `jit_compile()`，riscv64 / loongarch64 为纯解释执行；helper 表含 `bpf_probe_read`、`bpf_get_current_pid_tgid`、`bpf_get_current_comm`、`bpf_ktime_get_ns` 等 |
| 探针附着 | `kernel/src/perf/{kprobe,uprobe,tracepoint,raw_tracepoint,bpf}.rs`、`kernel/src/pseudofs/sysfs.rs` | 支持 kprobe / kretprobe / uprobe / tracepoint / raw tracepoint，`PERF_EVENT_IOC_SET_BPF` 已实现；`/sys/bus/event_source/devices/{k,u}probe/type` 已暴露（type 6/7，bcc/libbpf/aya 都按这个 ABI 探测），`format/retprobe` 也可读 |
| 用户态 eBPF 样例 | `apps/starry/ebpf/`（`syscall_count`、`kret`、`mytrace`、`rawtp`、`upb`、`upb2`、`profile`、`sched_trace`、`net_queue_poll`） | 全部基于 aya/Rust，四架构均为通过状态；是验证内核 eBPF 链路的第一手用例 |
| cgroup | `components/ax-cgroup/`（`node.rs`、`pids.rs`、`membership.rs`、`namespace.rs`） | 已有 cgroup 节点树、pids 控制器、成员关系与同步原语 |
| namespace | `kernel/src/namespace/`（`mnt.rs`、`uts.rs`）、`test-suit/starryos/qemu/system/test-{cgroup-ns,unshare-fs,per-ns-mounts,max-ns-entries,pidfd-*}` | 已有 mount/UTS 等命名空间与对应系统用例 |
| 性能观测 | `cargo xtask starry perf`（`scripts/axbuild/src/starry/perf/`）、`tools/qperf/` | 现成的 guest perf 采样 + 火焰图链路（`--mode tb` 走 QEMU gdbstub，另有 `--host-perf` 宿主侧指标），可直接用于 BuildStorm 的 CPU 侧热点定位 |
| 测试体系 | `test-suit/starryos/qemu/**`、`cargo xtask starry test qemu` | 大量系统调用/语义用例，可按需挑选与 BuildStorm 相关的子集做回归 |

### 2.1 明确缺口

1. ~~**没有 riscv64 / loongarch64 的内核内自编译流程。**~~ 已跑通：官方镜像内 `rustc`/`cargo`
   在 RISC-V64 上能离线编译 `arceos-helloworld`（依赖修掉 ELF 装载器的权限信封缺陷，见
   [BUILDSTORM.md](BUILDSTORM.md) §5.3），当前瓶颈是速度而不是可行性。
2. ~~**没有赛题口径的评测脚本。**~~ 已补齐：官方脚本与 judge 副本在 `venuos/upstream/buildstorm/`
   （sha256 对过 `final-2026`），赛题口径配置在 `venuos/configs/`，启动与计时入口是
   `venuos/scripts/run-qemu.sh`。
3. ~~**没有 BCC。**~~ 已决策：探针统一走 aya（Rust，预编译 BPF 对象），不构建 BCC 高级路径，BCC
   降为可选调研项（详见 §4）。理由：BCC 需要 guest 侧 clang/LLVM/libbpf + 内核侧 BTF/tracefs/若干
   helper，成本与"为 BuildStorm 固定瓶颈写探针"的收益不成比例；且 M3 探针必须挂在官方只读镜像的
   真实负载上，aya 预编译产物可直接运行，BCC 还需额外造一个可写镜像副本。
4. **BuildStorm 六轮基线已完成，热点仍需实测。** 2026-11-17 固定宿主核池批次的 RV/LA 中位数为
   2105.51 / 1425.24 s，详见 [PROFILING.md](PROFILING.md)。不同 affinity 下的旧 Linux 单轮不直接用来
   精算差距。folio 页缓存、只读文件页直映、PCP、`mprotect` 与 ext4 并行度仍按 M3 证据排优先级。
5. ~~**LoongArch 官方接线不通。**~~ 已打通：`ax-driver/virtio-blk-pci` 提供 VirtIO 块设备的
   PCI 通路（INTx 绑定 + 读清零 ISR 硬中断端点），LA 侧 `virtio-blk-pci` 可挂载根盘，
   证据见 M3.5 与 `venuos/logs/m35-la-virtio-blk-pci-20261111/`。

## 3. 里程碑

每个里程碑都以"可复现命令 + 真实日志"为完成标志；日志按第 6 节规范落盘。

### M0 基线与环境（本轮完成）

- 固定基线 commit、导入仓库、记录来源与 CI 证据。
- 宿主环境就绪：Rust 固定 nightly、musl 交叉工具链、`cargo-binutils`、镜像缓存。
- RISC-V64 / LoongArch64 内核可构建通过。
- 交付：`venuos/BASELINE.md`、`venuos/ENVIRONMENT.md`。

退出条件：`cargo xtask starry build --arch {riscv64,loongarch64}` 均退出码 0（已达成）。

### M1 赛题口径运行与计时口径（已完成两架构三轮基线）

- 新增赛题 QEMU 配置（8 核 8 GiB / 12 核 8 GiB，`-snapshot`），不改现有默认配置。
- 确认 QEMU 启动、`apk`、网络、`debugfs` 注入都可用。
- 拿到或对齐官方评测脚本，实现 `BUILDSTORM_*` 输出与计时。
- 产出第一份 RISC-V64 基线耗时（三次取中位数），记入日志。

退出条件：单轮完整跑通编译（无论快慢），日志里出现 begin/compile/ok 三段标记，退出码为 0。

### M2 guest 内工具链完备（rust 完成、gcc 完成；bcc 已降为可选）

- **rust**：在 guest 内提供固定 nightly（含 `rust-src`、`riscv64gc-unknown-none-elf` / bare target）、
  预置 cargo registry 与 git 依赖，做到 `--offline` 可编译 `arceos-helloworld`。
- **gcc**：`apk add gcc musl-dev binutils` 后能编译并运行 C 程序（已有 `apps/starry/gcc` 可作为回归）。
- **bcc（可选调研，不设退出条件）**：仅在需要复用现成 bcc 观测工具或现场改探针时再评估。若启动，
  只补最小 ABI（如 `BPF_OBJ_GET_INFO_BY_FD`），不构建 BTF/CO-RE 与 tracefs 路径（见 §4）。

退出条件：rust 与 gcc 两条工具链的成功标记能在 guest 串口日志中看到；bcc 不在退出条件内。

### M3 可观测性与调优探针

- 建立两套互补观测：
  1. CPU/调用栈：`cargo xtask starry perf`（采样，火焰图）；
  2. 内核路径计数与阻塞：基于 eBPF 的 kprobe/kretprobe 探针（锁等待、缺页、页缓存命中、块设备
     提交/完成、`mprotect`/`mmap` 频次），全部用 aya 预编译；riscv64 / loongarch64 为纯解释
     执行，探针程序按"per-CPU 计数优先、热路径按比例采样"控制开销（见 §4）。
- 探针只在独立 profiling 轮次开启，不进入计时轮次。
- 产出"BuildStorm 热点与瓶颈清单"，每项附证据（火焰图或探针计数）。

退出条件：能稳定回答"这轮时间花在哪 3 个内核路径上"，并且探针本身在 8 核下不 panic、不丢事件。

### M3.5 官方接线兼容（已完成：RISC-V virtio-mmio + LoongArch virtio-blk-pci）

- 2025 轮次判分把磁盘接成 virtio-blk；此前本仓库 virtio-blk 只有 FDT/MMIO 通路，
  RISC-V QEMU 可用，LoongArch（ACPI/PCI）因找不到 init 直接 panic。
- 已补：`drivers/ax-driver/src/virtio/block_pci.rs` 实现 PCI transport 注册（ACPI INTx 路由绑定、
  读清零 ISR 字节的硬中断端点、DMA 一致性校验），复用 `block.rs` 里同一套块运行时；
  构建开关是 `ax-driver/virtio-blk-pci`（`venuos/configs/build-loongarch64-qemu.toml` 已切换）。
- 已完成证据（`venuos/logs/m35-la-virtio-blk-pci-20261111/`）：LA64 以 `-device virtio-blk-pci`
  作根盘启动到 `root@starry` 提示符，`block device virtio-blk online with 1 hctxs across 12 CPUs`，
  4 MiB 文件写入/读回/复制 md5 一致；同轮 RISC-V64 `virtio-mmio` 回归同样通过。
- BuildStorm（官方镜像 + 官方 QEMU + `-smp 12 -m 8G`）：LA 三轮 1522.42 / 1513.31 / 1526.24 s，
  中位数 **1522.42 s**，judge 脚本分 180/180（详见 [BUILDSTORM.md](BUILDSTORM.md) §5.5）。
  RV 三轮 2202.61 / 2283.78 / 2198.99 s，中位数 **2202.61 s**，脚本分 136.4/180（§5.6）。
- 仍建议：判分机若走 MSI-X 而非 INTx，需要另补 MSI-X 向量分配（当前只支持 INTx）。

### M4 性能优化

按 M3 证据排序，优先做能提升多核并行度而不是只削单次系统调用的改动。候选方向（来自 MossOS
公开报告的同类根因，需在本仓库代码上逐项确认是否仍然存在）：

| 方向 | 关注位置 |
| --- | --- |
| 缺页路径不要把慢操作放在地址空间锁内 | `os/StarryOS/kernel/src/mm/`、`ax-mm` |
| 页缓存粒度与预读（folio/fault-around）、只读文件页直接映射 | `ax-fs-ng` 页缓存、`mm` 的 COW 路径 |
| 物理页分配/释放的 per-CPU 缓存 | `memory/ax-alloc` |
| `mprotect` 按 VMA 定位 + 批量 TLB 刷新 | `kernel/src/mm/`、`ax-cpu` TLB |
| 文件系统与块设备：锁外数据 I/O、多请求在途 | `fs/ax-fs-ng`、NVMe/virtio-blk 驱动（`drivers/`） |
| 目录项 / inode 元数据并发缓存 | `ax-fs-ng` |

每一项都必须附"优化前后同一配置三次测量"的数据，且不得让 `cargo xtask starry test qemu` 的
相关子集回退。

退出条件：RISC-V64 与 LoongArch64 都能稳定跑完整轮，且有可复现的耗时下降。

### M5 交付

- 提交物：内核代码、赛题口径配置、评测/计时脚本、探针与调优记录、复现文档。
- 对外交付文档仍用中文，代码注释用英文，遵守根 `AGENTS.md`。

## 4. eBPF / BCC 计划的边界（2026-11 口径收窄：能实现性能探针即可）

- 定位：**用 eBPF 做调优观测**，目标是"能实现性能探针"，不把 eBPF 当卖点功能。优先保证：
  附着链路稳定、探针开销可控（8 核下 <5% 墙钟影响）、事件不丢。
- **主路线 = aya 预编译探针**：沿用 `apps/starry/ebpf/` 现有 9 个样例的构建与运行链路（四架构通过），
  M3 的计数/时延探针全部用这条链实现，配合 `cargo xtask starry perf`（qperf 采样）。
- **BCC 仅保留为可选调研项**：不构建 BTF（`BPF_BTF_LOAD`、`/sys/kernel/btf/vmlinux`）、tracefs
  （`/sys/kernel/debug/tracing/kprobe_events`）等高级路径；`BPF_OBJ_GET_INFO_BY_FD`、
  `BPF_LINK_CREATE`/`BPF_PROG_ATTACH`、`bpf_get_current_task`、`bpf_probe_read_user{,_str}`、
  `bpf_perf_event_output` 等 ABI 缺口暂不补，仅在 bcc 调研真正需要时按最小集合评估。
- **执行引擎与 JIT 结论（已记录，暂无行动）**：riscv64 / loongarch64 在
  `kernel/src/perf/bpf.rs::OwnedEbpfVm` 中走 rbpf 纯解释器，仅 x86_64 打开 `jit_compile()`。
  是否给 riscv64 / loongarch64 打开 JIT：经查 rbpf 的 `cranelift` feature（cranelift-jit 0.127）
  与内核 `#![no_std]` 构建不兼容（cranelift 依赖 std，内核目标上无法编译），且 cranelift 的 riscv64
  后端成熟度低于 x86_64/aarch64，打开还需维护解释器/JIT 双路径一致性；**结论偏向不打开**，若后续
  探针开销实测显著超出 5% 预算再重新评估。
- 上游可复用样例保留在 `apps/starry/ebpf/`；竞赛自有 Aya 探针放 `venuos/probes/`，遵循竞赛资产边界，不引入 bcc 脚本目录。
- 探针写法纪律（解释器形态下）：程序尽量短、用 per-CPU 计数 map 避免竞争与丢事件、只在测量窗口
  开探针（tracepoint gate）、kretprobe 只用于低速率路径（锁、块设备），缺页/系统调用等热路径先
  全量计数确认数量级，超预算再按比例采样。

## 5. 与上文参考实现的关系

可以参考思路，但不能照搬代码：MossOS 与 EvilOS 都是各自独立的内核实现（MossOS 亦源自 StarryOS
早期演化），我们的内核代码与它们不同源。可借鉴的是：

- 评测口径与日志格式（`BUILDSTORM_*`、每轮 `-snapshot`、三次取中位数）；
- 优化项的因果链（哪个锁、哪条路径、为什么限制并行度）；
- 风险清单（walk 页表锁、COW 抖动、ext4 全局锁、`-snapshot` 对宿主 I/O 计数的干扰）。

## 6. 度量与记录规范

1. **每轮必须固定**：内核 commit、QEMU 版本与完整命令行、根文件系统镜像 sha256、vCPU 数与内存、
   `-snapshot` 开关、宿主机是否空闲。
2. **计时口径**：被测区间只包含 `cargo xtask arceos build -p arceos-helloworld`；工具链与 minibuild
   校验不计时。三次串行取中位数，同时记录最小值/最大值。
3. **同时记录**：宿主侧 QEMU 的 `%CPU`（当作"有效核数"）、RSS、宿主 I/O 读写量，1 秒间隔采样。
4. **日志落盘**：`venuos/logs/<阶段>-<日期>-<arch>/`，包含 `console.log`、`summary.tsv`、
   `cmd.txt`。日志不进 Git（见 `venuos/logs/.gitignore`）。
5. **失败也要留证**：超时、panic、卡住都单独记录并说明，不把"跑到一半没输出"当作通过。
6. **profiling 与计时分离**：带探针或 gdbstub 的运行一律不计入性能数据。

## 7. 风险与待决问题

| 风险 | 影响 | 处理 |
| --- | --- | --- |
| ~~拿不到官方评测镜像/脚本~~ | 已消除 | 镜像到手并核对 sha256，官方脚本副本已入库（`venuos/upstream/buildstorm/`） |
| ~~LoongArch 缺 virtio-blk PCI 通路~~ | 已消除（M3.5）：LA 侧 `virtio-blk-pci` 可作根盘 | 已实现 PCI transport；判分机若用 MSI-X 仍需补向量分配 |
| 判分传 `init=` 而内核只认 `rdinit=` | 测例脚本不自动运行，判定失败 | 尽早确认，必要时补 `init=` 支持（10 余行 + 用例） |
| guest 内 rustc 在 8 核 QEMU TCG 下更慢（MossOS 本地 354 s，评测机可能更慢） | 单轮时间成本高，迭代慢 | 开发期先在宿主机缩小规模（`-p arceos-helloworld` 单包 + 限定 jobs）跑通链路，再跑全量 |
| QEMU 版本差异（评测 10.0.2 / apt 10.2.1 / CI 11.1.1） | 跨环境数据不可比 | 已自建官方同源 10.0.2 作为默认模拟器，只在该版本内做横向对比 |
| ~~bcc 依赖的内核 ABI 缺失较多，补全成本高~~ | 已决策 | 探针主路线定为 aya 预编译 + qperf 采样（已四架构通过），BCC 降为可选调研、不补 BTF/tracefs 等高级 ABI（§4） |
| LoongArch 走 UEFI 动态平台，启动与 12 核 SMP 稳定性风险更高 | 双平台得分不均衡 | RISC-V 先出成绩（已能跑 BuildStorm），LoongArch 先补驱动；每次改动同时验证两架构构建 |
| 沙箱限制（tar、网络速度）影响协作 | 环境搭建与依赖获取慢 | 见 [ENVIRONMENT.md](ENVIRONMENT.md#4-已知环境坑)；依赖尽量预置到镜像缓存 |

## 8. 下一步（按顺序）

宿主环境、官方 QEMU、官方镜像、Linux 基线内核都已就位（[ENVIRONMENT.md](ENVIRONMENT.md)），
RISC-V64 已经能跑通完整 BuildStorm 并拿到计时（[BUILDSTORM.md](BUILDSTORM.md) §5.2）：
StarryOS 2294.82 s，同机 Linux 594.78 s，`B ≈ 1616 s` 意味着再快 1.42 倍即可拿满时间分。

1. ~~**LoongArch 的 virtio-blk PCI 通路**（M3.5）~~：已完成，LA 用 `virtio-blk-pci` 能挂载根盘，
   BuildStorm 三轮中位数 1522.42 s、脚本分 180/180（M3.5）。下一步是两架构基础优化前的定位：
   QEMU 平均只跑到 2.5 / 12 核，并行度是首位瓶颈。
2. **确认判分口径**：磁盘类型（virtio-blk 还是 nvme）与是否传 `init=`；镜像无 init，
   内核目前只认 `rdinit=`。
3. **两架构三轮取中位数**：已完成。历史轮次见 [BUILDSTORM.md](BUILDSTORM.md) §5.5、§5.6；
   2026-11-17 的固定核池批次中位数为 RV 2105.51 s / LA 1425.24 s。单轮绑核并行筛查为
   RV 2138.22 s（+1.55%）/ LA 1407.09 s（−1.27%），均在预设 ±2% 内，后续研发采用并行。
   这是新绑核、NUMA 与并行配置的总体筛查，正式优化前后仍以相同配置各取三轮中位数。
4. **热点定位**：`cargo xtask starry perf` + eBPF 探针定位缺页、页缓存、ext4 锁与分配器热点（M3）。
   本轮 RV/LA 控制轮为 2200.75 / 1438.59 s，资源变化模式相近，详见 [PROFILING.md](PROFILING.md) §3.5。
   后续共享路径候选优化优先在 LA 快速筛选，保留的改动再验证 RV；当前双架构探针批次继续完成。
   单架构试跑使用匹配的单架构控制数据，最终两架构各自做优化前后三轮验证。
5. **M3 探针落地**（主路线，取代原 bcc 项）：按 §4 口径用 aya 写缺页 / 页缓存 / 块设备 / 锁等待的
   计数与时延探针（先 kprobe 符号挂点拿数据，再对热路径补正式 tracepoint）；bcc 仅按需评估。
