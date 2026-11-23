# Venuos

Venuos 是面向操作系统比赛（决赛 BuildStorm + CAgent 类负载）的 TGOSKits / StarryOS 竞赛分支。
仓库其余目录保持 TGOSKits 原样，本目录只保存竞赛侧基线、环境与目标记录，便于之后按需从
上游 `rcore-os/tgoskits` 摘取修复而不必处理大面积冲突。

## 文档

| 文档 | 内容 |
| --- | --- |
| [BASELINE.md](BASELINE.md) | fork 来源 commit、基线选择依据、导入与构建验证记录 |
| [ENVIRONMENT.md](ENVIRONMENT.md) | 宿主机依赖、已完成的配置、QEMU 安装清单、常用命令 |
| [GOALS.md](GOALS.md) | 赛题目标、里程碑、已知起点能力、度量规范与风险 |
| [BUILDSTORM.md](BUILDSTORM.md) | 官方测例（`final-2026`）的计分细则、脚本实际行为、与官方评测环境的差异对照 |
| [BUILDSTORM-OPTIMIZATION.md](BUILDSTORM-OPTIMIZATION.md) | BuildStorm 运行特征、参考项目经验、潜在瓶颈与优化验证清单 |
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

提交前先运行：

```sh
venuos/scripts/check-seams.sh
```

## 当前状态（2026-11-10）

| 项 | RISC-V64 | LoongArch64 |
| --- | --- | --- |
| 赛题口径启动（8/12 核 8 GiB，官方 QEMU 10.0.2） | 通过 | 仅 `nvme`；官方 `virtio-blk-pci` 接线不通 |
| 官方镜像 + 官方脚本 | `TOOLCHAIN ok`、`MINIBUILD ok`、`elapsed_s=2294.82` | 未跑（等 PCI 驱动） |
| Linux 6.12.116 同口径基线 | `elapsed_s=594.78` | 内核可启动，测例未跑 |

下一步按 [BUILDSTORM.md](BUILDSTORM.md) §6：先补 LoongArch 的 virtio-blk PCI 通路，再确认判分口径
（磁盘类型、是否传 `init=`），然后做三轮中位数与热点定位。

## 快速开始

```sh
cd ~/Venuos
. venuos/env.sh

# 构建 StarryOS（RISC-V64）
cargo xtask starry build --arch riscv64

# 准备 Alpine 根文件系统（已预置镜像缓存）
cargo xtask starry rootfs --arch riscv64

# 运行（需要 qemu-system-riscv64，见 ENVIRONMENT.md）
cargo xtask starry qemu --arch riscv64
```

## 与上游的关系

- 上游：`https://github.com/rcore-os/tgoskits`，分支 `dev`。
- 本仓库历史从一次完整树导入开始，不含上游 Git 历史；首个提交标题为
  `fork: from tgoskits commit <sha>`。
- 需要上游后续修复时执行 `git remote add upstream <url>`、`git fetch upstream dev` 后
  `git cherry-pick <sha>`；不要合并两条无关历史。
