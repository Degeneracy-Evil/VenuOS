# 开发基线记录

## 1. fork 来源

| 项目 | 值 |
| --- | --- |
| 上游仓库 | `https://github.com/rcore-os/tgoskits` |
| 上游分支 | `dev` |
| 基线 commit | `ef5b1fa3d9be768abf530bde76124a98d935d910` |
| 提交时间 | 2026-11-09 09:29:59 +0800 |
| 提交标题 | `fix(ax-net): bind the vsock connection request before publishing it (#2774)` |
| 上游 tree（对象名） | `38be77299df0969d7a9f14573fcd6d219d98247f` |
| 导入方式 | `git archive <sha>` 全树导入，不带上游历史 |
| 首个提交 | `fork: from tgoskits commit ef5b1fa3d9be768abf530bde76124a98d935d910` |

## 2. 选择依据

1. **这是 fork 时 `dev` 分支的最新提交，且该精确提交的持续集成结论为成功。**
   对应 GitHub Actions：workflow `CI`、run `42545878462`、event `push`、conclusion `success`。
   同一树上还跑过 `Release-plz`（success）与定时任务 `Docs Pages`（failure，仅文档站定时部署，
   不影响代码路径）。
2. **此前三个提交的 CI 失败不构成基线风险。** 我逐个核对了失败任务集合：
   `0a9c47a8e1`（run `42545634856`）共有 40 个任务，唯一失败项是
   `AxVisor / Board ROC-RK3568-PC · Linux guest`，即 AxVisor 在实体板卡上的 Linux 客户机
   用例；本分支不使用那条路径。其后的 `38e8984171`、`e194381a61` 是同一批次连续合入，
   失败项同属板卡路径；最后一个 `ef5b1fa3d` 的完整树 CI 已通过。
3. **选择 tip 而不是更早的提交，是为了避免基线缺失已合入的 StarryOS 正确性修复。**
   这几天合入的 epoll 扫描引用、`perf` 文件与 `bpf_perf_event_output` 隔离、kprobe
   休眠上下文文本补丁、tty 前台进程组等提交都在基线内，直接与后续 eBPF 探针和
   BuildStorm 负载相关，回退到更早的提交等于重新引入已知问题。

## 3. 导入完整性验证

导入后逐对象比对，结论是内容与上游 tree 一致：

| 检查 | 结果 |
| --- | --- |
| 上游 tree 条目总数 | 9791（含 2 个 submodule gitlink） |
| 实际导入文件与符号链接 | 9789 |
| `git hash-object` 与上游 blob 逐一比对 | 除 22 个“指向目录的符号链接”（`.claude/skills/* -> ../../.agents/skills/*`）外全部一致；这 22 项按目录语义比对一致 |
| 未跟踪文件 / 本地改动 | 无 |

两点说明：

- 两个 submodule（`apps/starry/cpu-video-test/assets`、`apps/starry/cpu-audio-test/assets`）没有
  初始化。它们只服务于 CPU 音视频测试应用，与本次赛题无关；需要时执行
  `git submodule update --init`。
- 会话环境里 GNU tar 1.35 在深层目录创建时报 `Function not implemented`，因此导入与
  工具链解压改用 Python `tarfile` 完成。这是宿主沙箱限制，不是仓库问题。

## 4. 基线构建验证（已完成）

环境见 [ENVIRONMENT.md](ENVIRONMENT.md)。两条命令都在本机实际执行并通过：

```sh
. venuos/env.sh
cargo xtask starry build --arch riscv64      # 退出码 0
cargo xtask starry build --arch loongarch64  # 退出码 0
```

| 项 | RISC-V64 | LoongArch64 |
| --- | --- | --- |
| 冷构建耗时（cargo build 阶段） | 165.65 s | 180.41 s |
| 产物 | `target/riscv64gc-unknown-none-elf/release/starryos.bin`（9 062 720 B，含 RISC-V Image 头校验） | `target/loongarch64-unknown-none-softfloat/release/starryos`（245 684 200 B，UEFI/PIE） |
| 附带产物 | `starryos.axbt`（AXBT 符号表）、`starryos.axks` | 同左 |

RISC-V64 根文件系统也已生成并校验：

```sh
cargo xtask starry rootfs --arch riscv64
# target/axbuild/rootfs/rootfs-riscv64-alpine.img
# Alpine 3.23.6，ext4，2.9 GB
```

镜像来源为 `tgosimages` v0.0.14，归档文件 `rootfs-riscv64-alpine.img.tar.xz`
（sha256 `240143bef8c19978a32baa05b5952f752c4cdcf6295e93f00cd7b938a18c086c`）。

## 5. 运行验证

两个目标平台都已完成端到端验证（QEMU 10.2.1），详见
[ENVIRONMENT.md](ENVIRONMENT.md#5-验证记录2026-11-09)：

| 项 | RISC-V64 | LoongArch64 |
| --- | --- | --- |
| 启动到 `root@starry:~#` | 通过 | 通过（UEFI 动态平台，`platform = acpi`） |
| guest 内 gcc 编译运行 C 程序 | 24/24 断言通过 | 24/24 断言通过 |
| guest 内 eBPF（aya `sched_trace`） | 45449 条记录 | 71197 条记录 |
| 赛题口径启动（8–12 核 / 8 GiB） | `nproc` = 8，`MemTotal` 8.34 GB | `nproc` = 12，`MemTotal` 8.35 GB |

## 6. 首轮记录

本节保留最初单轮运行时的记录；后续进展见第 7 节。基线之后已完成（详见 [BUILDSTORM.md](BUILDSTORM.md)）：赛题口径 QEMU 配置固化为
`venuos/configs/build-{riscv64,loongarch64}-qemu.toml` 与 `venuos/scripts/run-qemu.sh`
（8 核 8 GiB / 12 核 8 GiB、`-snapshot`、官方同源 QEMU 10.0.2）；官方 Debian glibc 镜像到手并
跑通 guest 内 `rustc`/`cargo`；RISC-V64 第一轮 BuildStorm 实测 `elapsed_s=2294.82`，
同机 Linux 基线 `594.78 s`。

尚未验证：

- **多核下的行为与性能**：只证明赛题配置能启动、核与内存可见，调度正确性、锁竞争与页缓存
  并行度均未测量；BuildStorm 也只有单轮数据，还不是可复现的中位数基线。
- **LoongArch 官方接线**：官方判定用 `virtio-blk-pci`，本仓库 virtio-blk 只有 FDT/MMIO 通路，
  该接线启动即 `No working init found`，需要补 PCI transport（见 BUILDSTORM.md §5.4）。
- **`init=` 启动参数**：官方镜像没有 init，内核目前只接受 `rdinit=`；判分若传 `init=` 需补支持。
- **BCC**：只用 aya 验证过 eBPF 链路，BCC 的 guest 内现场编译 + libbpf 装载未验证。
  基线已知缺口：`BPF_BTF_LOAD`、`BPF_LINK_CREATE`、`CPUMAP`、`DEVMAP` 未实现。
- `x86_64` / `aarch64` 目标、实体板卡路径、Axvisor 路径未在本分支验证，也不在近期目标内。
- 性能数据只能在同一 QEMU 版本（官方同源 10.0.2）内横向比较，见
  [GOALS.md](GOALS.md#6-度量与记录规范)。

## 7. 三轮基线批次

2026-11-17 从提交 `4a58aa5ef3f2afdd09d1dcbc0f679a5d5708d2e4` 冻结内核与启动资产，
使用官方 QEMU 10.0.2 和镜像，按 RV1、LA1、RV2、LA2、RV3、LA3 在后台串行运行。
两架构三轮均通过官方脚本：RV 为 `2115.30 / 2105.51 / 2090.13 s`，中位数 **2105.51 s**；
LA 为 `1425.24 / 1405.01 / 1434.58 s`，中位数 **1425.24 s**。
LoongArch 已通过官方 virtio-blk-pci 接线运行完整编译，第 6 节对应缺口已修复。

运行目录为 `venuos/logs/baseline-20261117-164320/`。CPU affinity、冻结哈希、单轮结果、监督器状态和
最终中位数文件约定见 [PROFILING.md](PROFILING.md)。本批次与早期未固定宿主 CPU 集合的单轮成绩不直接比较。
