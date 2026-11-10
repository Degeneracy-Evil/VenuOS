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
| [DEVELOPMENT.md](DEVELOPMENT.md) | 开发规范：目录分层、提交分类、接缝清单、与上游 rebase 的节奏 |
| [UPSTREAM.md](UPSTREAM.md) | 上游接缝台账：每个被改的上游路径、原因、类别与处理方式 |
| `upstream/buildstorm/` | 从 `oscomp/testsuits-for-oskernel` 取回的官方脚本与 judge（含 sha256 与获取方式） |
| `scripts/` | `run-qemu.sh`（官方 QEMU 启动）、`check-seams.sh`（接缝校验） |
| `configs/` | 竞赛口径的 StarryOS 构建配置 |

提交前先运行：

```sh
venuos/scripts/check-seams.sh
```
| `env.sh` | 一个 shell 内的开发环境（交叉工具链、libudev、镜像缓存） |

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
