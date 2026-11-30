# STLBPS 修复后的双架构 BuildStorm 对照

临时修复 LA64 QEMU 的 STLBPS 写入丢失后，Venuos 并未继续表现为接近 Linux：同十二核的三轮中位数为 Venuos 567.28 秒、Linux 464.13 秒，Venuos 慢 22.22%。RV64 保持原官方 QEMU，中位数为 663.46／563.00 秒，慢 17.84%。本轮补齐了完整负载证据，原先“LA64 接近 Linux、RV64 明显落后”的对照受到 LA64 模拟器问题影响。

## 1. 固定输入

本轮只改变 LA64 模拟器中的一个 helper，沿用[热访问实验](TRANSLATION-RECOVERY-20261130.md)的四份冻结内核。计时运行读取官方磁盘的逐字节私有副本，所有 guest 写入使用临时快照；没有改动生产内核、原 QEMU 安装或官方镜像。

### 1.1 内核与负载

每个架构的两种系统使用同一份官方镜像和镜像内的 `/glibc/buildstorm_testcode.sh`，Rust 工具链为 nightly-2026-05-28。完整编译仍构建 `arceos-helloworld`，以脚本报告的 `/proc/uptime` 差值为正式指标，不能将整段 VM 墙钟替换成该指标。

| 目标 | 冻结输入 | 内核标识 |
| --- | --- | --- |
| Venuos RV64 | `fork-pte-flush-20261129/candidate` | ELF `dfd70601…`，启用 Svvptc 与 fork 子根延迟刷新候选 |
| Venuos LA64 | `cpu-mm-probes-20261130/candidate-la64` | 源码 `3e2ca581`，ELF `42f657f4…`，选定生产配置 |
| Linux RV64 | `linux-comparison-20261127/inputs/linux-rv64` | Linux 6.12.116，内核 `c43ef2f3…` |
| Linux LA64 | `linux-comparison-20261127/inputs/linux-la64` | Linux 6.12.116，内核 `c493aaaa…`，16 KiB 普通页 |

完整摘要和绝对输入路径保存在 [prepared.json](results/buildstorm-stlb-20261130/checks/prepared.json)。两架构 Venuos 的既有 feature 策略没有完全统一，因此本轮比较的是这些冻结配置的完整负载表现，不能把所有差异直接解释成 ISA 指令成本。

### 1.2 模拟器修复

LA64 从现有官方 10.0.2 加 July142025 补丁源码复制出独立构建树，先构建 `control`，再仅修改 `helper_csrwr_stlbps` 并增量构建 `fixed`。两者共享 configure 参数和其余对象文件；修复前后均为本地成对重编译，control 不是原安装二进制的相同字节。RV64 始终使用原安装官方 QEMU，显式设置 `svvptc=on`。

补丁在返回旧值之前保存 `env->CSR_STLBPS = val`，并从新值提取 PS 进行检查。源码副本审计核对 75,697 个普通文件和 39 个符号链接，代码差异只有该 helper；修复增量日志只有该对象重编译和重新链接。补丁与实际 helper 反汇编分别保存在 [qemu-stlbps.patch](experiments/buildstorm-stlb/qemu-stlbps.patch)、[构建记录](results/buildstorm-stlb-20261130/checks/qemu-builds.json) 和归档中的 `qemu-*-helper-disassembly.log.gz`。

三次独立、只读的 GDB 启动检查读取了每次全部 12 个 vCPU：control Linux 的 STLBPS 全为 12，fixed Linux 全为 14，fixed Venuos 全为 12。它们验证真实启动后的状态，没有将调试时间计入正式样本。对应记录见 [control Linux](results/buildstorm-stlb-20261130/checks/preflight-control-linux/host-state.json)、[fixed Linux](results/buildstorm-stlb-20261130/checks/preflight-fixed-linux/host-state.json) 和 [fixed Venuos](results/buildstorm-stlb-20261130/checks/preflight-fixed-venuos/host-state.json)。

## 2. 测量条件

`experiments/buildstorm-stlb/run.py` 负责准备、逐次运行、判定和保留已完成前缀。它复用既有磁盘冷缓存与 QMP 绑核实现，不改写官方工作负载，也不在正式计时中连接 GDB、加载插件或采样调用链。

### 2.1 运行隔离

所有条件均使用 12 vCPU、8 GiB，包括 RV64；这是与此前专项一致的等核诊断条件。宿主 NUMA 1 的 CPU 90、92 至 112 分配给 vCPU，114／116 用于 emulator，并预留 SMT 兄弟；内存不强制 NUMA 绑定。每次启动前通过 `mincore` 核对私有磁盘剩余驻留字节为零。

Venuos 经 `cargo xtask starry test qemu --fixed-elf` 使用冻结 ELF，项目准备构建在 VM 启动之前完成；包装器核对实际加载的内核、initrd、UEFI、变量模板和 QEMU 摘要。Linux 经既有 `run-qemu.sh` 直接启动冻结内核。整个矩阵串行执行，没有并发 VM、宿主构建或大文件审计干扰计时。

### 2.2 样本与判定

每轮包含 LA64 control／fixed 各两种系统，以及 RV64 两种系统，共六次；第二轮反转两系统和 LA64 两变体的顺序，第三轮恢复首轮顺序。全部三轮共 18 个成功完整样本，计划、完成记录和逐次命令均归档，不根据耗时删样。

每次必须同时满足工具链成功、小构建成功、唯一 `BUILDSTORM_COMPILE mode=multi ok=true`、12 核、产物至少 500,000 字节、脚本退出零、外层运行器退出零。LA64 所有正式产物为 1,714,568 字节，RV64 为 1,681,000 字节；每次还运行官方 judge。失败匹配不能替代这些成功判定。

## 3. 完整编译结果

`analyze.py` 只读取计划中的 18 个完成记录，分别保留三轮原值、范围、比值之比及同轮配对比值。所有表格单位为秒，正式指标取三轮中位数。

### 3.1 全部样本

下表保留 control Linux 首轮较慢的 625.18 秒，以及 Venuos control 第三轮较快的 563.59 秒；没有用后续稳定样本替换它们。

| 架构与模拟器 | 系统 | 第一轮 | 第二轮 | 第三轮 | 中位数 | 最小–最大 |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| LA64 control | Linux | 625.18 | 580.45 | 596.61 | 596.61 | 580.45–625.18 |
| LA64 control | Venuos | 584.16 | 582.00 | 563.59 | 582.00 | 563.59–584.16 |
| LA64 fixed | Linux | 464.13 | 458.76 | 468.88 | 464.13 | 458.76–468.88 |
| LA64 fixed | Venuos | 567.28 | 566.94 | 570.89 | 567.28 | 566.94–570.89 |
| RV64 官方 QEMU | Linux | 557.95 | 563.00 | 563.28 | 563.00 | 557.95–563.28 |
| RV64 官方 QEMU | Venuos | 663.46 | 662.18 | 666.30 | 663.46 | 662.18–666.30 |

原值、主机阶段跨度及详细计算见 [summary.json](results/buildstorm-stlb-20261130/checks/summary.json)。同一架构 control／fixed 的内核与磁盘完全相同，跨架构绝对秒数仍不能作为硬件效率的直接比较。

### 3.2 修复收益与系统差距

Linux LA64 的完整负载中位数由 596.61 降到 464.13 秒，减少 132.48 秒，即 22.21%。Venuos 中位数由 582.00 降到 567.28 秒，减少 14.72 秒，即 2.53%；其前后样本范围重叠，不能据此单独确认一项稳定的 Venuos 优化收益，更不能将它称为消除了 Venuos 的 STLB 容量限制。

| 比较条件 | Venuos 中位数 | Linux 中位数 | Venuos/Linux | Venuos 相对差额 |
| --- | ---: | ---: | ---: | --- |
| LA64 control | 582.00 | 596.61 | 0.976 | 快 2.45%，少 14.61 秒 |
| LA64 fixed | 567.28 | 464.13 | 1.222 | 慢 22.22%，多 103.15 秒 |
| RV64 官方 QEMU | 663.46 | 563.00 | 1.178 | 慢 17.84%，多 100.46 秒 |

fixed LA64 的三个同轮 Venuos/Linux 比值为 1.222、1.236、1.218，RV64 为 1.189、1.176、1.183。方向并非只由一个中位数位置产生；这仍是小样本实验，没有额外推断置信区间或统计显著性。

## 4. 跨架构解释

本轮直接测得 LA64 的参照修正会改变完整 BuildStorm 的相对位置。它补充了上一轮单项读取的机制证据，但专项六倍变化没有被直接外推为完整负载六倍收益。

### 4.1 归一化方向

修复后的 `R = (Venuos_RV / Linux_RV) / (Venuos_LA / Linux_LA) = 0.964`，没有出现 RV64 相对 Linux 的额外落后比 LA64 更严重的形态。两架构当前都存在约两成差距；“LA64 接近 Linux、额外问题必在 RV64”不再是这组冻结输入支持的判断。

两边的绝对中位数余量都约 100 秒，不代表已经证明相同调用链造成了相同成本。共享缺页事务、各架构后端、页策略和模拟器缓存行为仍需按实际负载权重定位；本轮没有把余量分配给某个机制，也没有证明 RV64 实现已经没有可优化之处。

### 4.2 历史成绩边界

原官方 QEMU 上的历史成绩仍是对应官方环境的真实结果，临时修复不能改写这些成绩。本轮 RV64 为 12 核，历史官方 RV64 8 核结果不能直接并入本表；LA64 control 是同源重编译，亦不能把它与原安装二进制的历史结果当成相同字节的同期配对。

Linux LA64 与 Venuos 的页粒度仍为 16 KiB／4 KiB，本轮只修正 STLBPS 写入，没有构建页粒度统一的另一套 Linux。该结果也不等同于实体硬件性能，或全部工作负载上的跨架构结论。

## 5. 失败记录与验证

准备与运行中的失败保留原日志，只有完整通过所有判定的记录才进入第 3 节。没有在修复测量包装器时改变工作负载或放宽产物、退出状态等完成条件。

### 5.1 包装器修正

首次启动新 QEMU 因 ROM 搜索路径缺失而失败，随后给两份 LA64 QEMU 统一加入原安装的 `-L` 目录。一次 Venuos 运行因命令回显含字面量失败标记而被误判，改为 `printf` 分段输出；另一次因探针通用 `panic` 正则命中正常依赖 `panic_abort` 而中断，收窄到实际 `panicked at` 信息。三个失败目录均归档，两次被包装器中断的编译尝试均重新测量，没有成功耗时被丢弃。

驱动修正发生在对应 VM 退出之后。先前已完成的 Linux 625.18 秒样本保留，`resume` 只从有效前缀之后继续；[driver-revisions.json](results/buildstorm-stlb-20261130/checks/driver-revisions.json) 保存前后摘要、原因和该前缀。这里的两次包装器中断不应被误报成内核编译失败。

### 5.2 完整性检查

18 次正式运行的独立宿主 `BEGIN` 到结果跨度比 guest 指标多 0.250–1.705 秒，包含串口边界和产物检查等额外工作，不能作为精确计时误差扣除。其量级不足以解释本轮 17%–22% 的系统差距。正式日志中未检出 SIGBUS、Bus error、SIGSEGV 或实际 panic；既有 rustc SIGBUS 仍按原约定单独记录，没有在此宣称修复。

[最终审计](results/buildstorm-stlb-20261130/checks/final-audit.json) 核对源文件 guard、实际 QEMU 与冻结内核、固件、原盘与私有盘、绑核、冷缓存、退出状态及全部自有 QEMU 进程退出。大镜像、QEMU、内核和固件留在本地日志目录；仓库只保存补丁、驱动、摘要、配置及无损压缩证据。

归档共 302 个文件，301 项 SHA-256、95 份日志解压摘要、10 个当前及归档 Python 源文件的语法、源码归档一致性、报告数值和本地链接检查通过；差异空白与 `venuos/scripts/check-seams.sh` 检查通过。

## 6. 复现入口

本机输入由 `prepared.json` 固定，运行路径已经存在时拒绝覆盖。移机需要先恢复大输入，并按摘要核对；小型归档不能独立代替磁盘、内核和 QEMU。

### 6.1 构建变体

从 [ENVIRONMENT.md](ENVIRONMENT.md) 对应的 QEMU 源码创建独立副本，在独立构建目录使用 `--target-list=loongarch64-softmmu --enable-slirp --disable-werror --disable-docs --enable-plugins`；完整实际 configure 命令保存在 [build-command.json](results/buildstorm-stlb-20261130/checks/build-command.json)。先以 `ninja -j 48 qemu-system-loongarch64` 构建并保存 `qemu-control-la64`，再对源码副本应用本实验补丁，以相同目标增量构建并保存 `qemu-fixed-la64`。

两份产物放到输出目录，保留原安装的 ROM／固件目录。不要覆盖原安装或用另一个版本的发行包代替 control；否则无法单独判断这项修复的收益。

### 6.2 串行测量

完成输入恢复和成对 QEMU 构建后，以下入口准备官方原盘的私有副本、验证寄存器，再执行三轮完整矩阵。新的输出目录仍需具备第 6.1 节的两个产物。

```bash
. venuos/env.sh
python3 venuos/experiments/buildstorm-stlb/run.py --output venuos/logs/buildstorm-stlb-20261130 prepare
python3 venuos/experiments/buildstorm-stlb/run.py --output venuos/logs/buildstorm-stlb-20261130 preflight
python3 venuos/experiments/buildstorm-stlb/run.py --output venuos/logs/buildstorm-stlb-20261130 matrix
python3 venuos/experiments/buildstorm-stlb/analyze.py --output venuos/logs/buildstorm-stlb-20261130
python3 venuos/experiments/buildstorm-stlb/evidence.py --output venuos/logs/buildstorm-stlb-20261130 --archive venuos/results/buildstorm-stlb-20261130
```

本轮两个包装器中断后的实际续跑命令为相同入口的 `resume`，对应日志均保存。独立寄存器检查使用本机隔离 GDB 工具目录和相同 QEMU 的 DWARF；正式矩阵不启用这些调试选项。本轮没有 Rust 或生产内核改动，不需要扩大到无关 Rust 构建与 Clippy 矩阵。
