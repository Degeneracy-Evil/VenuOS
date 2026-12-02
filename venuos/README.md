# Venuos

Venuos 是面向操作系统比赛（决赛 BuildStorm + CAgent 类负载）的 TGOSKits / StarryOS 竞赛分支。
竞赛配置、脚本和记录集中在本目录；上游改动限定在 [DEVELOPMENT.md](DEVELOPMENT.md) 登记的接缝，
并由 [UPSTREAM.md](UPSTREAM.md) 记录，便于继续跟进上游。

## 文档

| 文档 | 内容 |
| --- | --- |
| [BASELINE.md](BASELINE.md) | fork 来源 commit、基线选择依据、导入与构建验证记录 |
| [ENVIRONMENT.md](ENVIRONMENT.md) | 宿主机依赖、已完成的配置、QEMU 安装清单、常用命令 |
| [GOALS.md](GOALS.md) | 赛题目标、里程碑、已知起点能力、度量规范与风险 |
| [BUILDSTORM.md](BUILDSTORM.md) | 官方测例（`final-2026`）的计分细则、脚本实际行为、与官方评测环境的差异对照 |
| [BUILDSTORM-OPTIMIZATION.md](BUILDSTORM-OPTIMIZATION.md) | BuildStorm 运行特征、参考项目经验、潜在瓶颈与优化验证清单 |
| [BUILDSTORM-RESULT-20261124.md](BUILDSTORM-RESULT-20261124.md) | 当前选定源码、双架构 MossOS 配对结果、配置与冻结内核 |
| [BUILDSTORM-LINUX-20261127.md](BUILDSTORM-LINUX-20261127.md) | 当前生产配置与 Linux 的双架构三轮串行比较及剩余差距 |
| [BUILDSTORM-RV12-20261127.md](BUILDSTORM-RV12-20261127.md) | RV64 十二核 Linux/Venuos 对照、增核收益与跨架构归一化差距 |
| [TIMER-SSTC.md](TIMER-SSTC.md) | RV64 Sstc 定时器方案、双路径验证与分离的性能/事件计数 |
| [SVVPTC.md](SVVPTC.md) | 固件识别的新 PTE 可见性优化、三轮扩展开关收益、剩余差距与未解决 SIGBUS |
| [SFENCE-RESIDUAL-20261129.md](SFENCE-RESIDUAL-20261129.md) | Svvptc 后失效精度对照、含固件计数、进程创建请求与剩余差距 |
| [FORK-PTE-FLUSH-20261129.md](FORK-PTE-FLUSH-20261129.md) | RV64 fork 子页表刷新来源、默认关闭候选与三轮官方 QEMU 收益 |
| [BUILDSTORM-FLAME-20261128.md](BUILDSTORM-FLAME-20261128.md) | 双架构完整编译火焰图、叶子自耗时、真实入口次数及调用来源 |
| [RV64-TRAP-REVIEW-20261128.md](RV64-TRAP-REVIEW-20261128.md) | RV64 定时器正常返回复制、CSR 模拟成本与 trap 开销疑点复查 |
| [LINUX-RV64-IRQ-READ-20261128.md](LINUX-RV64-IRQ-READ-20261128.md) | Linux IRQ 实现对照、原始内核 CSR 次数与重复读取注入实验 |
| [IRQ-CALLCHAIN-20261129.md](IRQ-CALLCHAIN-20261129.md) | 同轮定时器调用链配对计时、分段 CPU 成本及 IRQ 主因假设复查 |
| [TRAP-BOUNDARY-20261129.md](TRAP-BOUNDARY-20261129.md) | trap 汇编、IRQ 返回调度与跨 CPU 续体计时，直接 CPU 与等待跨度对照 |
| [USER-IFUNC-20261129.md](USER-IFUNC-20261129.md) | RV64 用户态 memcpy 分派与同镜像完整编译负结果、宿主 CPU 差额 |
| [RV64-TLB-20261129.md](RV64-TLB-20261129.md) | QEMU 两层 TLB 差异、Svvptc 开关对照与千万次失效来源 |
| [FILE-READ-PROBES-20261130.md](FILE-READ-PROBES-20261130.md) | 文件首次读的逐页发布成本、只读邻页批次与稀疏访问放大 |
| [FAULT-PUBLICATION-20261130.md](FAULT-PUBLICATION-20261130.md) | 文件缺页准备和所有者发布的细分诊断、单 pin 内联试验 |
| [FAULT-CONCURRENCY-20261201.md](FAULT-CONCURRENCY-20261201.md) | 同一 MM 异页缺页的 RV64 对照、发布与回滚缺口、分阶段补全顺序 |
| [LA64-MPROTECT-20261130.md](LA64-MPROTECT-20261130.md) | LA64 同权限保护快捷路径的专项对照与回归 |
| [HOTSPOT-AUDIT-20261201.md](HOTSPOT-AUDIT-20261201.md) | 剩余疑点逐项复核、双架构缺页细分及 LA64 对齐与实际叶子因果对照 |
| [CPU-MM-PROBES-20261130.md](CPU-MM-PROBES-20261130.md) | 双架构纯计算与内存专项、逐阶段成本及 RV64 页策略对照 |
| [TRANSLATION-RECOVERY-20261130.md](TRANSLATION-RECOVERY-20261130.md) | 跨架构热访问对照、LA64 STLBPS 写入丢失与寄存器因果实验 |
| [BUILDSTORM-STLB-20261130.md](BUILDSTORM-STLB-20261130.md) | STLBPS 临时修复后的双架构完整编译、三轮系统对照与参照差距 |
| [MOSSOS-PERFORMANCE.md](MOSSOS-PERFORMANCE.md) | 连续优化、功能证明、负结果与撤回记录 |
| [CACHE-INDEX.md](CACHE-INDEX.md) | 共享缓存索引的同步设计、并发生命周期验证与 Linux 配对性能比较 |
| [MM-REGISTRY.md](MM-REGISTRY.md) | 可选缺页邻页复用 MM 身份，减少全局注册表查询及其配对验证 |
| [OBSERVABILITY.md](OBSERVABILITY.md) | 定向 CPU 栈、调度、futex、编译进程树及分段窗口的契约与限制 |
| [QPERF-TUNING.md](QPERF-TUNING.md) | qperf 内联筛选实现、真实回归与短窗口成本 |
| [PROFILING.md](PROFILING.md) | 后台三轮基线、qperf 与 eBPF 工具、观测基础设施修复 |
| [FLAMEGRAPHS.md](FLAMEGRAPHS.md) | 全程、计时段与非计时段火焰图，采样容量和分层采集流程 |
| [CI.md](CI.md) | 私有库 CI、双架构构建与回归、手动完整套件入口 |
| [DEVELOPMENT.md](DEVELOPMENT.md) | 开发规范：目录分层、提交分类、接缝清单、与上游 rebase 的节奏 |
| [UPSTREAM.md](UPSTREAM.md) | 上游接缝台账：每个被改的上游路径、原因、类别与处理方式 |
| `upstream/buildstorm/` | 从 `oscomp/testsuits-for-oskernel` 取回的官方脚本与 judge（含 sha256 与获取方式） |
| `scripts/` | `run-qemu.sh`（官方 QEMU 启动）、`check-seams.sh`（接缝校验） |
| `configs/` | 竞赛口径的 StarryOS 构建配置 |
| `env.sh` | 一个 shell 内的开发环境（交叉工具链、libudev、镜像缓存） |
| `logs/` | 本地运行日志；手动备份到独立 `backup/performance-20261117` 分支，见 [PROFILING.md](PROFILING.md) §6 |

LA64 后续调优可显式选择 [同权限保护配置](configs/build-loongarch64-qemu-mprotect-unchanged.toml)，其相对 heap-prefault 的唯一特征差异及三轮对照见 [专项记录](LA64-MPROTECT-20261130.md)。

提交前先运行：

```sh
venuos/scripts/check-seams.sh
```

## 当前状态（2026-11-24）

BuildStorm 的选定源码为 `b03b67f`，正式结果使用同核串行冷缓存比较，完整输入及验证见 [验收报告](BUILDSTORM-RESULT-20261124.md)。

| 项 | RISC-V64 | LoongArch64 |
| --- | --- | --- |
| 官方QEMU配置 | 8核/8GiB | 12核/8GiB |
| Venuos 完整编译/s | 739.61 | 567.30 |
| MossOS 对照/s | 750.87 | 676.60 |
| 耗时减少 | 1.50% | 16.15% |
| 完整样本数 V/M | V2 / M3 | V1 / M1 |

两架构均通过官方工具链、小构建与完整编译判定。CAgent 按本次约定后续处理。

RV实际Venuos两次/Moss三次；任意第三Venuos有效耗时都使三次中位数不高于 741.44 s，仍不超过参考中位数。第三候选因此受控取消且未计样本，上界证明和全部实测值见验收报告。

## 快速开始

日常调优默认使用 STLBPS 修复版 QEMU，阶段节点再显式切回比赛版本；两种环境的安装、摘要与切换见 [ENVIRONMENT.md 第 4.3 节](ENVIRONMENT.md#43-调优默认模拟器)。

以下使用选定RV64构建配置进行常规启动；官方性能复测使用验收报告中的冻结内核、官方镜像和固定8/12核参数。

```sh
cd ~/Venuos
. venuos/env.sh

# 构建选定性能配置（RISC-V64）
cargo xtask starry build --config venuos/configs/build-riscv64-qemu-mprotect-fresh-pte.toml

# 准备 Alpine 根文件系统（已预置镜像缓存）
cargo xtask starry rootfs --arch riscv64

# 运行（需要 qemu-system-riscv64，见 ENVIRONMENT.md）
cargo xtask starry qemu --config venuos/configs/build-riscv64-qemu-mprotect-fresh-pte.toml
```

## 与上游的关系

- 上游：`https://github.com/rcore-os/tgoskits`，分支 `dev`。
- 本仓库历史从一次完整树导入开始，不含上游 Git 历史；首个提交标题为
  `fork: from tgoskits commit <sha>`。
- 需要上游后续修复时执行 `git remote add upstream <url>`、`git fetch upstream dev` 后
  `git cherry-pick <sha>`；不要合并两条无关历史。
