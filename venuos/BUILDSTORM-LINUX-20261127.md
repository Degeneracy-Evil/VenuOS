# BuildStorm 与 Linux 的性能比较

本次在当前分支 `092c419` 上核验生产代码，使用选定源码 `b03b67f` 的冻结内核，重新串行测量 Linux 6.12.116 与 Venuos。LA64 的 Venuos 比 Linux 少用 6.72 秒，耗时低 1.16%。RV64 的 Venuos 比 Linux 多用 159.35 秒，耗时高 26.99%；追平需要将当前耗时降低 21.25%。

## 1. 实测差距

比较使用官方 `BUILDSTORM_COMPILE` 的 `elapsed_s`，即 guest 内通过 `/proc/uptime` 测得的完整 `cargo xtask arceos build -p arceos-helloworld` 耗时。预构建 `tg-xtask` 不计时，每次启动使用新的磁盘快照。

### 1.1 中位数

每个系统、每种架构实际完成三次编译，取中位数。差值为 Venuos 减 Linux，百分比为 `(Venuos / Linux - 1) × 100`，负值表示 Venuos 用时更少。

| 架构 | QEMU 配置 | Venuos / s | Linux / s | 差值 / s | 耗时差 | 耗时比 V/L |
| --- | --- | --- | --- | --- | --- | --- |
| LA64 | 12 核 / 8 GiB | 574.00 | 580.72 | -6.72 | -1.16% | 0.988 |
| RV64 | 8 核 / 8 GiB | 749.78 | 590.43 | +159.35 | +26.99% | 1.270 |

LA64 两个系统的实测耗时区间重叠，1.16% 的中位数差小于样本波动，因此将其解释为基本持平，不据此声称稳定领先。RV64 的两个耗时区间没有重叠，当前主要性能差距在这一架构；追平 Linux 需要省去约 159 秒，将 Venuos 当前耗时降低 21.25%。

两架构使用不同的官方核数配置，因此只作同架构系统间比较，不将两架构耗时合并为总分或平均差距。

### 1.2 完整样本

全部 12 次运行的工具链、小构建、完整编译、产物字节门槛和脚本退出状态均通过。同架构产物大小在两个系统的全部样本间一致，guest 耗时与宿主捕获的计时段长度之差均小于 2 秒。

| 架构 | 系统 | 第 1 / 2 / 3 次耗时 / s | 最小–最大 / s |
| --- | --- | --- | --- |
| LA64 | Venuos | 574.00 / 565.11 / 577.27 | 565.11–577.27 |
| LA64 | Linux | 568.79 / 602.93 / 580.72 | 568.79–602.93 |
| RV64 | Venuos | 745.32 / 751.91 / 749.78 | 745.32–751.91 |
| RV64 | Linux | 590.43 / 581.55 / 590.81 | 581.55–590.81 |

按第 1、2、3 组依次运行，每组先 LA64 后 RV64；LA64 的系统顺序为 Linux→Venuos、Venuos→Linux、Linux→Venuos，RV64 取相反顺序。失败或未完成运行不得填入有效样本。

## 2. 比较条件

运行始于 `2026-11-27T12:44:22.131339+08:00`，结束于 `2026-11-27T15:05:32.295275+08:00`。本次复用经过校验的生产冻结产物，未修改内核实现或构建配置。

### 2.1 输入与计时

当前 HEAD 与冻结生产源码的 Rust 差异仅为 `cow.rs` 中测试函数内的六条断言。RV64 使用 `build-riscv64-qemu-mprotect-fresh-pte.toml`，LA64 使用 `build-loongarch64-qemu-heap-prefault.toml`；冻结 ELF、BIN、符号归档、UEFI 资产与 Linux 内核、配置的摘要保存在 [机器记录](results/buildstorm-linux-20261127.json)。

`buildstorm-baseline.py::run_round` 负责运行官方脚本、采集串口及宿主编译起止时间、验证成功标记并调用原始 judge。`run-frozen-buildstorm.py::cool_private_disk` 在私有磁盘副本上执行 `fdatasync` 和 `POSIX_FADV_DONTNEED`，通过连续两次 `mincore=0` 才允许启动。每轮前后核验私有磁盘、QEMU 和内核摘要，原始官方镜像及 guest 编译负载均保持原样。

QEMU 固定为组委会同源的 10.0.2 补丁版本，RV64 使用 VirtIO MMIO，LA64 使用 VirtIO PCI。Linux 通过 `init=/bin/sh` 启动后执行同一 `/bin/sh /glibc/buildstorm_testcode.sh`，Venuos 采用其原生产启动链。启动差异在计时段之外。

### 2.2 宿主与适用范围

`qemu_pinning.py` 通过 QMP 将每个 vCPU 固定到独立物理核心，并保留 SMT 同胞和独立 emulator 核心。同架构全部样本实际使用相同 NUMA 节点 1、vCPU 核心与 emulator 核心；内存沿用宿主默认 NUMA 策略，没有强制绑定。正式运行串行执行，未同时启动其他本任务 VM、构建或 profiling。

结果仅描述本机 QEMU TCG 下的官方 BuildStorm 负载，不能推断实体板卡性能、其他工作负载或全部 Linux 配置。三次样本用于报告中位数和实测波动，不作统计显著性断言。原 judge 日志中的分数使用脚本自带基线常量，不能替代本次实测 Linux 基线；本报告不据此声称正式平台分数。

## 3. 复现与证据

本地原始记录位于 `venuos/logs/linux-comparison-20261127/`。`plan.json` 保存完整运行顺序、输入和环境，`completed.json` 保存实际完成记录；每次运行目录保留 `manifest.json`、`cache-precondition.json`，其 `{arch}-1/` 子目录保留 `console.log`、`host.tsv`、`affinity.json`、`cmd.txt`、`result.json` 和 `judge.txt`。长期跟踪的摘要见 [机器记录](results/buildstorm-linux-20261127.json)，其中还保存全部输入摘要、串口摘要、宿主计时和物理核心分配。

本次实际执行 `python3 venuos/logs/linux-comparison-20261127/run.py`，由编排脚本依次调用现有正式运行器。该目录保存冻结 Linux 输入和本次运行脚本；重复完整批次时应复制脚本到新的 `venuos/logs/` 子目录，以保留原始记录。单独复测 Venuos 可使用 [此前验收报告](BUILDSTORM-RESULT-20261124.md) 第 3.1 节的冻结运行入口，指定新的输出目录。
