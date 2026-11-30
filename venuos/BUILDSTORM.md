# BuildStorm 赛题事实与评测环境对照

本文保留比赛脚本、官方环境口径与历史实测。后续日常调优默认使用已测量的 STLBPS 修复版 QEMU，阶段节点再显式切回比赛版，切换与结果标注见 [ENVIRONMENT.md 第 4.3 节](ENVIRONMENT.md#43-调优默认模拟器)。

来源：`https://github.com/oscomp/testsuits-for-oskernel`，分支 `final-2026`，
commit `b5ec6ef8497e1818cbdec3b54bb722f036e57972`（2026-07-29，`Merge pull request #60
from Alayfolk64/fix/buildstorm-timed-baseline`）。

取回的文件放在 `venuos/upstream/buildstorm/`，逐文件用 `git hash-object` 与上游 git 对象比对一致：

| 文件 | sha256 |
| --- | --- |
| `buildstorm_testcode.sh`（`scripts/`） | `2f656a668076803fb465409374b6bcbb1fcbbc4f5c17a72b8ea4695668b9b33e` |
| `cagent_testcode.sh`（`scripts/`） | `4be062a417119d9a2bc630e8eec782998aed37978644d4302a982641db117074` |
| `judge_buildstorm-glibc.py`（`judge/`） | `f9bc3c5c640217947775759b5b02aa4ceedfa76728d25d4f06d94ef5bc9d64dd` |
| `judge_cagent-glibc.py`（`judge/`） | `86b7460b2b24aa8b50cbaefb39e8cd1f677b6e9e5fcc7ed798151c191e35a74c` |
| `testsuits-README.md`（仓库 `README.md`） | `20eb5abc1e23ebed2cef18c5ca0265ee59be2741b44127e6ecc35500e02eb947` |

重新获取：

```sh
git clone --depth 1 -b final-2026 https://github.com/oscomp/testsuits-for-oskernel /tmp/oscomp-testsuits
# 或用代理取单文件：
curl -fsSL https://ghfast.top/https://raw.githubusercontent.com/oscomp/testsuits-for-oskernel/final-2026/scripts/buildstorm_testcode.sh
```

## 1. 计分结构

决赛两道题各 200 分、各占 50%，合计按 100 分记。BuildStorm 的 200 分拆成 180 分脚本分 + 20 分
人工文档分，脚本分由 `judge_buildstorm-glibc.py` 解析串口日志得到：

| 项 | 分值 | 判定 |
| --- | --- | --- |
| `BUILDSTORM_TOOLCHAIN ok` | 8 | guest 内 `rustc --version && cargo --version` 成功 |
| `BUILDSTORM_MINIBUILD ok` | 12 | `cargo new` + `cargo build` + 运行输出 `Hello, world!` |
| `BUILDSTORM_COMPILE mode=multi ok=true` | 40 | 编译成功门槛（返回码 0、产物存在且 ≥ 500000 字节） |
| 编译加速分 | 120 | `120 × clamp((2B − t) / B, 0, 1)` |

- `t` 是 guest 内 `/proc/uptime` 测出的编译耗时，只覆盖 `cargo xtask arceos build -p arceos-helloworld`；
  `tg-xtask` 的预构建明确不计时。篡改时钟或 `/proc/uptime` 视为作弊。
- `B` 是同一磁盘、同一评测机、同一 QEMU 配置下 Linux 的实测基线。judge 内的自检常量：
  RISC-V64 `B = 1616.09 s`、LoongArch64 `B = 1985.21 s`，可用 `judge/config.json` 的
  `baseline.rv_s` / `baseline.la_s` 覆盖，平台正式判分可能使用别的值。
- 换算：`t ≤ B` 拿满 120；`t ≥ 2B` 得 0。以 `B = 1616 s` 为例，`t = 400 s` → 120 分，
  `t = 800 s` → 60 分，`t = 1200 s` → 30 分。所以**只要编译成功且跑进约 1600 s（RV）/ 2000 s（LA），
  时间分就是满分**，这与上一届 MossOS 的 354–496 s 是同一量级。
- judge 只对核数做告警（`EXPECTED_CORES = {riscv64: 8, loongarch64: 12}`），不因此扣分，但核数不足
  会让时间分失真，正式评测机要求不少于 8 物理核。

## 2. 官方脚本的实际行为（关键细节）

`buildstorm_testcode.sh` 在 **guest 内**执行，逐条读下来有几处硬约束：

1. 先 `mount -t proc proc /proc`、`-t sysfs sysfs /sys`、`-t devtmpfs devtmpfs /dev`（失败可忽略）。
2. `export PATH=/root/.cargo/bin:...`、`HOME=/root`、`RUSTUP_HOME=/root/.rustup`、
   `CARGO_HOME=/root/.cargo`、`RUSTUP_TOOLCHAIN=nightly-2026-05-28`、`CARGO_NET_OFFLINE=true`
   —— **guest 内 Rust 固定 nightly-2026-05-28，全程离线**。
3. 架构映射：`loongarch64` → `--arch loongarch64`，`riscv64` → `--arch riscv64`。
4. 计时前执行 `rm -rf target/<axtgt>`（RV 是 `target/riscv64gc-unknown-linux-musl`），所以
   **预置编译产物没有意义**，每次都是从零编译。
5. 计时命令：`timeout 14400 cargo xtask arceos build -p arceos-helloworld --arch "$AXARCH"`，
   工作目录是 `/work/tgoskits`；输出同时 `tee /work/buildstorm.build.out`。
6. 产物判定：`find target -type f \( -name 'arceos-helloworld' -o -name 'helloworld' \)`，
   取第一个，要求 ≥ 500000 字节。
7. 计时用 `/proc/uptime` 第一列（秒，两位小数），两端各读一次相减。

由此得到两条对策略有影响的结论：

- **被测负载由镜像里的 `/work/tgoskits` 决定，不是我们的 fork。** 我们的内核只需把这份源码
  编译得又快又稳，改不进"编什么"。镜像里的 tgoskits 快照与我们仓库的版本可能不同。
- **guest 根文件系统是 Debian glibc 镜像**，不是我们开发时用的 Alpine musl。官方镜像含
  Debian 用户态 + Rust 工具链 + tgoskits 源码 + cargo 离线缓存，通过百度网盘分发。

CAgent 题（另外 200 分）也在同一个 glibc 镜像里跑：`cagent_testcode.sh` 启动
`./simple_llm_server 8080` 与 10 个 `./agent_lite` 任务，用 `busybox` 做外部工具，覆盖
`date`/网络连接统计/`/proc` 信息/文件读写与查找，含时间奖励（< 超时的 50% 加 10%）。

## 3. 我们当前环境 vs 官方评测环境

官方评测环境以 `/home/wzy/os-contest-image/Dockerfile`（commit `7e6dc2a`）为准。

### 3.1 宿主侧

| 项 | 官方（os-contest-image） | 本机现状 | 影响 |
| --- | --- | --- | --- |
| 基础系统 | ubuntu:24.04 | Ubuntu 26.04.1 | 无实质影响 |
| QEMU | 源码构建 `qemu-10.0.2-la-patchJuly142025`，装到 `/opt/qemu-bin-10.0.2`；target-list = loongarch64/riscv64/aarch64/x86_64 softmmu，`--enable-slirp` | apt `1:10.2.1+ds-1ubuntu3.3` | **中风险**：LoongArch 有官方补丁，版本也不同；我们只在 10.2.1 上验证过启动与 eBPF |
| 宿主 Rust | 默认 `nightly-2025-01-18`，另装 2024-02-03/05-01/08-01、2025-02-01/05-20，多套 `cargo-binutils` | `nightly-2026-09-04`（tgoskits 固定）+ `cargo-binutils 0.4.0` | 无影响：只影响我们编内核 |
| 交叉 C 工具链 | bootlin `riscv64-lp64d-musl-2024.02`、`riscv64-linux-musl-cross`、`loongarch64-linux-musl-cross`、`gcc-13.2.0-loongarch64-linux-gnu`、`loongarch64-linux-gnu-gcc8`、kendryte、`gcc/g++-riscv64-linux-gnu`、`gcc-riscv64-unknown-elf`、`musl-tools` | `~/opt/{riscv64,loongarch64,aarch64,x86_64}-linux-musl-cross`（gcc 11.2.1 / 13.2.0 / 11.2.1 / 11.2.1） | 对 BuildStorm 无影响；做板卡或 C 测试时再补 glibc 交叉 |
| 调试 | `gdb-multiarch` | 缺 | 低：内核调试建议补 |
| 镜像操作 | `libguestfs-tools`、`qemu-utils`、`fusefat` | 只有 `qemu-utils`；我们用 `debugfs`/`e2fsprogs` | 低：官方 Debian 镜像若是 ext4，`debugfs` 够用；若是 FAT/组合镜像再补 `fusefat` |
| 其它 | `libclang-19-dev`、`libsdl2-dev`、`libgtk-3-dev`、`libvirglrenderer-dev`、`texinfo`、`automake`、`tini`、`python3-pip` | clang/lld 21.1.8、`tini`、无 pip/gtk/sdl/virgl | 低：只与 GUI/图形类 app 相关 |
| 构建 QEMU 的依赖 | `libglib2.0-dev`、`libpixman-1-dev`、`libslirp-dev`、`meson`、`ninja-build` | 全部缺（`ninja` 有） | **仅在要自建官方 QEMU 时需要** |

### 3.2 Guest 侧

| 项 | 官方 BuildStorm 镜像 | 我们的开发 rootfs | 影响 |
| --- | --- | --- | --- |
| 用户态 | Debian glibc | Alpine 3.23.6 musl | 已解决：官方镜像已到手并跑通（§5.1、§5.2），glibc 动态链接与 `/work/tgoskits` 离线编译都验证过 |
| Rust | `nightly-2026-05-28` | 无（开发镜像不需要） | 已确认：镜像内为 `nightly-2026-05-28-<arch>`，`/root/.rustup` 与 `/root/.cargo` 完整，`CARGO_NET_OFFLINE=true` 可编译 |
| 磁盘 | 平台统一提供（百度网盘分发） | tgosimages v0.0.14 Alpine ext4 | 官方镜像两架构 sha256 已记录（§5.1）；性能数据仍不可跨镜像比较 |
| 计时口径 | `/proc/uptime` | 同 | 我们的内核已实现 `/proc/uptime`（`kernel/src/pseudofs/proc.rs:2155`，基于单调时钟） |
| 核数 | `-smp 8`（RV）/ `-smp 12`（LA），`-m 8G` | 默认配置 1 核 512M | 已固化为 `venuos/configs/build-*-qemu.toml` + `venuos/scripts/run-qemu.sh`，不再靠手工命令行 |

### 3.3 注意：`os-contest-image` 仓库里那份判分页面是旧轮次

`T202510056995244-2537.html` 是 2025-07 的一次提交结果，QEMU 参数是 `-m 1G -smp 1`、
`qemu.timeout=1200`，属于上一届格式。当前 BuildStorm 以 `final-2026` 分支脚本与 judge 为准，
不要用那份页面推当前配置。

## 4. 已完成的宿主侧验证

被测命令在本机（原生 x86_64）能跑通，产物与官方脚本的判定条件一致：

```sh
. venuos/env.sh
cargo xtask arceos build -p arceos-helloworld --arch riscv64
```

- 墙钟 22.2 s（cargo 编译阶段 20.99 s；本机 179 逻辑核）。
- 产物 `target/riscv64gc-unknown-linux-musl/release/arceos-helloworld`，4 071 792 字节，
  满足 `≥ 500000` 且能被脚本的 `find -name arceos-helloworld` 命中。
- 目标三元组是 `riscv64gc-unknown-linux-musl`，与脚本里 `rm -rf target/$AXTGT` 的清理路径一致。

这说明：命令形态、产物名、产物大小都与官方脚本对得上。当时剩下的两个变量（guest 镜像、官方 QEMU）
已在 §5.1 / §5.2 消除：镜像与 QEMU 都换成官方同源版本后，同一脚本给出了可解析的实测数据。

## 4.1 官方 QEMU（10.0.2）上的复测结果

用 `~/opt/qemu-10.0.2`（官方源码 + LoongArch 补丁）复跑，LoongArch64 全部通过：

| 检查 | 结果 |
| --- | --- |
| 1 核启动（`cargo xtask starry qemu --arch loongarch64`） | 到 `root@starry:~#` |
| 12 核 / 8 GiB（`venuos/scripts/run-qemu.sh --arch la64 --disk nvme`） | `nproc`=12、`cpu/online`=`0-11`、`MemTotal` 8349787 kB、`/proc/uptime` 形如 `90.13 1080.00` |
| guest gcc（`starry app qemu -t gcc`） | `=== total: 24 passed, 0 failed ===` |
| guest eBPF（`starry app qemu -t ebpf/sched_trace`） | `SCHED_TRACE_PASS: 73313 records` |

### 4.2 P0 发现：LoongArch 不支持 virtio-blk，磁盘接线可能直接启动失败

已公布的判分页面（`os-contest-image` 里的 2025 轮次）把磁盘接成
`-device virtio-blk-device/virtio-blk-pci`。用这种接线实测：

| 平台 / 接线 | 结果 |
| --- | --- |
| RISC-V64 `virtio-blk-device`（MMIO + FDT） | 正常启动到 shell，`nproc`=8，根文件系统挂载成功 |
| LoongArch64 `virtio-blk-pci` | 启动后 `panicked at entry.rs:81: No working init found` —— 根盘没被识别 |
| 两平台 `nvme` | 都正常 |

原因在驱动层，不是配置问题：

- `drivers/ax-driver/src/virtio/mod.rs:169`：静态传输注册时，`DeviceType::Block` 直接返回
  `"virtio-blk requires a resolved FDT IRQ binding"`；
- `drivers/ax-driver/src/virtio/block.rs:234`：`register_fdt_transport` 要求 FDT 里带 wired IRQ，
  且要求 DMA coherent。

即当前 virtio-blk 只有 FDT/MMIO 通路；LoongArch QEMU 是 ACPI/PCI（`platform = acpi`），没有这条通路，
所以 `virtio-blk-pci` 不会被探测。为了让 RISC-V 侧符合官方接线，并给 LoongArch 补 PCI 通路打基础，
新增了 `venuos/configs/build-{loongarch64,riscv64}-qemu.toml`，在默认驱动集合之外加上
`ax-driver/virtio-blk`（两者都保留 `nvme`）：

```sh
cargo xtask starry build -c venuos/configs/build-riscv64-qemu.toml --arch riscv64
```

**待确认**：2026 BuildStorm 判分时磁盘到底接成 virtio-blk 还是 nvme。若沿用 2025 的 virtio-blk，
LoongArch 侧必须先实现 virtio-blk 的 PCI 通路。

> 已解决：PCI transport 已实现，LA 实测见 §5.4 / §5.5（2026-11-11）。

## 5. 差异带来的风险与行动项

| 优先级 | 事项 | 状态 / 理由 |
| --- | --- | --- |
| ~~P0~~ 完成 | 官方 Debian glibc 镜像到手，验证"能启动 + 能跑 `rustc/cargo`" | 已完成：镜像 sha256 记录在 §5.1，`rustc 1.98.0-nightly` 在 guest 内可运行（依赖 §5.3 的 `mprotect` 修复） |
| ~~P0~~ 完成 | 用镜像里的 `/work/tgoskits` 原样跑官方脚本 | 已完成：RV 得到 `elapsed_s=2294.82`（§5.2） |
| ~~P0~~ 完成 | 自建官方 QEMU `10.0.2-la-patchJuly142025` | 已完成：`~/opt/qemu-10.0.2`，构建细节见 [ENVIRONMENT.md](ENVIRONMENT.md#41-官方评测用-qemu1002--loongarch-补丁)；LA 重测仍待 PCI 驱动 |
| **P0** | **LoongArch 实现 virtio-blk PCI 通路** | 官方 LA 接线是 `virtio-blk-pci`，我们的 virtio-blk 只有 FDT/MMIO 通路，LA 当前 0 分（§5.4） |
| **P0** | **确认判分是否传 `init=`** | 官方镜像没有 init，若判分用 `init=/glibc/buildstorm_testcode.sh` 而我们只认 `rdinit=`，脚本不会自动跑 |
| ~~P1~~ 完成 | 两架构各跑三轮取中位数 | 已完成：RV 中位数 2202.61 s（§5.6）、LA 中位数 1522.42 s（§5.5） |
| P1 | 用同一 QEMU、同一镜像测 Linux 基线，得到本地 `B` | RV 已有 594.78 s；LA 需等 PCI 驱动打通后同法测量 |
| P1 | 装 `gdb-multiarch` | 多架构内核调试 |
| P2 | 需要时补 `libguestfs-tools`/`fusefat`、glibc 交叉工具链 | 镜像操作与 C 测试；不影响 BuildStorm |

自建官方 QEMU 已执行，实际需要的 apt 包是 `libglib2.0-dev libpixman-1-dev libslirp-dev meson`，
另有一处源码改动（`subprojects/dtc/meson.build` 的 `werror`），完整命令见
[ENVIRONMENT.md](ENVIRONMENT.md#41-官方评测用-qemu1002--loongarch-补丁)。

## 5.1 Linux 基线测试流程

目标：在同一台机器、同一份官方磁盘镜像、同一 QEMU（`~/opt/qemu-10.0.2`）与同一
`-smp/-m` 下，用 **Linux 内核**跑一遍官方脚本，得到本机基线 `B_local`；再让 StarryOS 跑同一份
镜像，得到自己的 `t`。两者比值才是可以拿来和 judge 常量（RV 1616 s / LA 1985 s）对照的东西。

### 第 1 步：Linux 内核（已完成并验证启动）

源码：`linux-6.12.116`，来自清华镜像
`https://mirrors.tuna.tsinghua.edu.cn/kernel/v6.x/linux-6.12.116.tar.xz`
（sha256 `cb3ed3dfdd47e6ade49dc933db334fd86e24cadee920da612c262b0e9b6a511b`）。
交叉编译器用已有的 musl 交叉 gcc，内核是 freestanding，不需要 libc。

| 目标 | 源码树 | 产物 | 配置 |
| --- | --- | --- | --- |
| LoongArch64 | `~/opt/src/linux-6.12.116` | `vmlinux`（40 202 376 B） | `defconfig` + `DEVTMPFS_MOUNT`/`VIRTIO_NET`/`VIRTIO_MMIO` |
| RISC-V64 | `~/opt/src/linux-6.12.116-rv/linux-6.12.116` | `arch/riscv/boot/Image`（22 124 032 B） | `defconfig` + `DEVTMPFS_MOUNT` |

```sh
# LoongArch64（原树内构建）
cd ~/opt/src/linux-6.12.116
make ARCH=loongarch CROSS_COMPILE=$HOME/opt/loongarch64-linux-musl-cross/bin/loongarch64-linux-musl- defconfig
./scripts/config --enable DEVTMPFS_MOUNT --enable VIRTIO_NET --enable VIRTIO_MMIO
make ARCH=loongarch CROSS_COMPILE=... olddefconfig && make ARCH=loongarch CROSS_COMPILE=... -j96 vmlinux

# RISC-V64（另解一份源码；原树已有构建产物时 O= 会报 "source tree is not clean"）
cd ~/opt/src/linux-6.12.116-rv/linux-6.12.116
make ARCH=riscv CROSS_COMPILE=$HOME/opt/riscv64-linux-musl-cross/bin/riscv64-linux-musl- defconfig
./scripts/config --enable DEVTMPFS_MOUNT && make ARCH=riscv CROSS_COMPILE=... olddefconfig
make ARCH=riscv CROSS_COMPILE=... -j96 Image      # 注意是 Image，不是 vmlinux
```

RISC-V 必须用 `arch/riscv/boot/Image`：`vmlinux` 链接在 0x0，QEMU 直接加载会和 `mrom.reset`
重叠（`Some ROM regions are overlapping`）；LoongArch 则可以直接 `-kernel vmlinux`。

启动验证（都通过，QEMU 10.0.2，`-snapshot` 挂载我们现有的 Alpine 镜像）：

| 目标 | 关键参数 | guest 观察 |
| --- | --- | --- |
| LoongArch64 | `--disk virtio`（virtio-blk-pci）、12 核、8 GiB、`root=/dev/vda rw console=ttyS0,115200 earlycon init=/sbin/init` | `Linux 6.12.116 #1 SMP PREEMPT_DYNAMIC ... loongarch64`、`nproc`=12、`MemTotal` 8206256 kB |
| RISC-V64 | `--disk virtio`（virtio-blk-device MMIO）、8 核、8 GiB、同上 cmdline | `riscv64`、`nproc`=8、`MemTotal` 8140964 kB |

这也顺带证明：LoongArch 用 `virtio-blk-pci` 挂同一个镜像是**可行的**，之前 StarryOS 启动失败
纯粹是我们驱动的 PCI 通路缺失（见 §4.2），不是 QEMU 或镜像的问题。

### 第 2 步：官方磁盘镜像（已就位）

两架构镜像都已解压到宿主并核对 sha256，细节见 [ENVIRONMENT.md](ENVIRONMENT.md#42-官方评测镜像已就位)：
`~/sdcard-rv-pub.img`（`d74e4365…`）与 `~/sdcard-la-pub.img`（`d1410544…`），均为 15 032 385 536 B
的裸 ext4。镜像里没有 init，测试脚本必须由内核侧或串口命令启动。

### 第 3 步：测量（RISC-V 已完成，LoongArch 待驱动）

```sh
venuos/scripts/run-qemu.sh --arch la64 --kernel linux \
  --kernel-bin ~/opt/src/linux-6.12.116/vmlinux \
  --image /path/to/official-debian.img --disk virtio --smp 12 --mem 8G \
  --append 'root=/dev/vda rw console=ttyS0,115200 earlycon' \
  --timeout 3600 --log venuos/logs/linux-baseline-la64.log
python3 venuos/upstream/buildstorm/judge_buildstorm-glibc.py venuos/logs/linux-baseline-la64.log
```

STARRYOS 侧只把 `--kernel starry` 与 `--kernel-bin` 换掉即可，其余参数保持一致。

## 5.2 第一轮实测（RISC-V64，官方镜像 + 官方 QEMU）

镜像：`~/sdcard-rv-pub.img.gz` / `~/sdcard-la-pub.img.gz` 解压后均为 15 032 385 536 字节的
**裸 ext4 镜像（无分区表，偏移 0 就是 superblock）**，sha256：

```
d1410544e677e11efb1c240be6ffb201c89d6de58c9675e73314a696e4cefdc5  sdcard-la-pub.img
d74e436522f5946ca17280a7a25f17dbb6604b71fe675bb8a021ce8e849b334c  sdcard-rv-pub.img
```

镜像内容与官方脚本的假设一致：`/glibc/{buildstorm,cagent}_testcode.sh`、`/glibc/{busybox,agent_lite,
simple_llm_server,ss}`、`/work/tgoskits`、`/root/.cargo`、`/root/.rustup`
（`nightly-2026-05-28-<arch>`）。镜像里**没有任何 init**（无 `/sbin/init`、无 systemd、无
`/etc/inittab`），所以测试脚本必须由内核侧或串口命令启动；`/work/buildstorm.build.out` 是打包镜像时
在构建机上留的产物，其中 `cargo build` 阶段 311.95 s。

QEMU 接线按判分页面：RV `-device virtio-blk-device,bus=virtio-mmio-bus.0`，
LA `-device virtio-blk-pci`，`-snapshot`，8 GiB。

| 内核 | 命令 | 结果 |
| --- | --- | --- |
| Linux 6.12.116 | `run-qemu.sh --arch rv64 --kernel linux ... --cmd 'sh /glibc/buildstorm_testcode.sh'` | `TOOLCHAIN ok`、`MINIBUILD ok`、`COMPILE ok=true elapsed_s=594.78 cores=8 bytes=1681000` |
| **StarryOS（本仓库基线）** | 同上，`--kernel starry` | `TOOLCHAIN ok`、`MINIBUILD ok`、`COMPILE ok=true elapsed_s=2294.82 cores=8 bytes=1681000` |

结论：

- 编译能跑通，但 StarryOS 比同一台机器、同一镜像、同一 QEMU 配置下的 Linux **慢 3.86 倍**
  （2294.82 s vs 594.78 s），这是后续优化的总量。
- 按 judge 常量 `B = 1616.09 s` 计算：时间分 `120 × (2B − t)/B = 69.6`，本题脚本分
  `8 + 12 + 40 + 69.6 = 129.6 / 180`（折合决赛 32.4 / 50）。
- 只要再快 **1.42 倍**（t ≤ 1616.09 s）就能拿满 120 时间分；追平 Linux 需要 3.86 倍。
  这两条是完全不同的难度，先把 1.42 倍拿到手更现实。

### 5.3 跑通 BuildStorm 前必须修的内核缺陷（已修）

第一次用官方镜像启动时，`rustc`/`cargo` 全部失败：

```
rustc: error while loading shared libraries: cannot make segment writable for relocation: Permission denied
```

定位过程与结论：

1. `LD_DEBUG=reloc` 显示失败发生在重定位可执行文件自身（`rustup`，`readelf -d` 里有
   `(TEXTREL)` 标签）之后；glibc 对有文本重定位的 ELF 会把只读段 `mprotect` 成可写再打补丁。
2. 临时在 `sys_mprotect` 打印每次调用后抓到：

   ```
   MPROTECT FAIL addr=0x1000 len=0xb39000 prot=0x7 error=PermissionDenied
   ```

   `prot=0x7` 即 `PROT_READ|PROT_WRITE|PROT_EXEC`，正是 glibc 的文本重定位补丁。
3. 拒绝来自 `AddrSpace::protect_with_reported_flags` 的 `entry.max_rights().contains(flags)` 检查。
   根因是 ELF 装载器 `mm/loader.rs::map_elf` 建 VMA 时把 **maximum 权限位设成了初始权限**
   （代码段只有 R|X），而 Linux 在 `mmap_region()` 里对任何映射都无条件设置
   `VM_MAYREAD|VM_MAYWRITE|VM_MAYEXEC`，所以运行期 `mprotect` 可以扩权。

修复：`map_elf` 用 `backend.maximum_mapping_flags(flags)` 作为权限信封传给
`map_with_permissions`，与 `sys_mmap` 已有的做法一致。修完后 `rustup`/`rustc`/`cargo` 在
StarryOS 上正常运行（`rustc 1.98.0-nightly (57d06900f 2026-05-27)`）。

回归用例：`test-suit/starryos/qemu/system/test-mprotect-maywrite`（文本段可临时加写并恢复执行；
只读 fd 的私有映射可加写且写入不落盘）。实测：

| 内核 | 结果 |
| --- | --- |
| 未修复 | `FAIL ... mprotect(PROT_READ|PROT_WRITE|PROT_EXEC) on the read-only text segment | errno=13 (Permission denied)`，13 pass / 1 fail |
| 修复后 | 14 pass / 0 fail |

### 5.4 LoongArch64 状态：已解除阻断（virtio-blk PCI 通路落地）

官方 LA 接线是 `virtio-blk-pci`，而本仓库 virtio-blk 原先只有 FDT/MMIO 通路（见 §4.2），
StarryOS 在该接线下启动即 `No working init found`。现已补上 PCI transport
（`drivers/ax-driver/src/virtio/block_pci.rs` + `ax-driver/virtio-blk-pci` feature），
实测数据见 §5.5。

### 5.5 LoongArch64 BuildStorm 实测（官方镜像 + 官方 QEMU + virtio-blk-pci）

首轮通过后按 §6 规范串行跑了三轮，每轮都是新的 `-snapshot` 会话。固化的条件：

| 项 | 值 |
| --- | --- |
| 内核 | 启用 `ax-driver/virtio-blk-pci` 的 StarryOS（`cargo xtask starry build -c venuos/configs/build-loongarch64-qemu.toml`） |
| 引导 | UEFI + `/tmp/la-esp` 里 `EFI/BOOT/BOOTLOONGARCH64.EFI`（即上面构建出的 `starryos.bin`） |
| 根文件系统 | `~/sdcard-la-pub.img`，sha256 `d1410544e677e11efb1c240be6ffb201c89d6de58c9675e73314a696e4cefdc5`，15 032 385 536 B，裸 ext4、无 init（`/bin/sh` 作为 init 起 shell） |
| QEMU | `~/opt/qemu-10.0.2/bin/qemu-system-loongarch64`，`-machine virt -cpu la464 -smp 12 -m 8G -no-reboot`，磁盘 `-device virtio-blk-pci,drive=disk0`，`snapshot=on` |
| guest 命令 | `sh /glibc/buildstorm_testcode.sh; echo BUILDSTORM_SCRIPT_EXIT=$?` |
| 宿主 | 179 逻辑核，3 轮期间无其它重负载（load average ~2） |

| 轮次 | `elapsed_s` | cores | 产物字节 | judge 脚本分 | QEMU 平均 %CPU | 宿主 RSS 峰值 |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 1522.42 | 12 | 1 714 568 | 180.0 / 180 | 254% | 2814 MiB |
| 2 | 1513.31 | 12 | 1 714 568 | 180.0 / 180 | 274% | 2815 MiB |
| 3 | 1526.24 | 12 | 1 714 568 | 180.0 / 180 | 255% | 2794 MiB |
| **中位数** | **1522.42** | 12 | 1 714 568 | **180.0 / 180** | 255% | 2806 MiB |
| 最小值 / 最大值 | 1513.31 / 1526.24 | | | | | |

结论：

- `BUILDSTORM_TOOLCHAIN ok`、`BUILDSTORM_MINIBUILD ok`、`BUILDSTORM_COMPILE mode=multi ok=true`
  三项全过，judge 解析为 `scripted total = 180.0 / 180.0`（再加人工文档 20 分）。
- `t = 1522.42 s < B(LA) = 1985.21 s`，时间分拿满 120；三轮极差 12.93 s（0.85%），可当稳定基线。
- 同机 RV 基线是 2294.82 s（§5.2），LA 反而更快，差距来自 12 核 vs 8 核；两平台都还没做优化。
  RV 现已补到三轮中位数 2202.61 s（§5.6），与 LA 并列作为 M4 的对照基线。
- 并行度很低：QEMU 平均只跑到 254% ~ 274% CPU（≈2.5 / 12 核），说明 TCG 下的多核利用率
  是主要限制，也是 M4 的方向入口。

日志与机器可读汇总：`venuos/logs/buildstorm-la-virtio-pci-20261111/`（`console-{1,2,3}.log`、
`summary.tsv`、`host-sample-*.tsv`、`cmd.txt`；按 `venuos/logs/.gitignore` 不入库）。

### 5.6 RISC-V64 BuildStorm 三轮（virtio-mmio，基线固化）

§5.2 只有单轮 2294.82 s。现按同一口径串行跑三轮，每轮新的 `-snapshot` 会话；内核是本轮
提交后的 StarryOS（`cargo xtask starry build -c venuos/configs/build-riscv64-qemu.toml`）。

| 项 | 值 |
| --- | --- |
| 根文件系统 | `~/sdcard-rv-pub.img`，sha256 `d74e436522f5946ca17280a7a25f17dbb6604b71fe675bb8a021ce8e849b334c`，15 032 385 536 B |
| QEMU | `~/opt/qemu-10.0.2/bin/qemu-system-riscv64`，`-machine virt -cpu rv64 -bios default -smp 8 -m 8G -no-reboot`，磁盘 `-device virtio-blk-device,bus=virtio-mmio-bus.0`，`snapshot=on` |
| guest 命令 | `sh /glibc/buildstorm_testcode.sh; echo BUILDSTORM_SCRIPT_EXIT=$?` |

| 轮次 | `elapsed_s` | cores | 产物字节 | judge 脚本分 | QEMU 平均 %CPU | 宿主 RSS 峰值 |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 2202.61 | 8 | 1 681 000 | 136.4 / 180 | 246% | 3260 MiB |
| 2 | 2283.78 | 8 | 1 681 000 | 130.4 / 180 | 248% | 3255 MiB |
| 3 | 2198.99 | 8 | 1 681 000 | 136.7 / 180 | 245% | 3213 MiB |
| **中位数** | **2202.61** | 8 | 1 681 000 | **136.4 / 180** | 246% | 3255 MiB |
| 最小值 / 最大值 | 2198.99 / 2283.78 | | | | | |

结论：

- 三项门槛全过（`TOOLCHAIN ok`、`MINIBUILD ok`、`COMPILE ok=true`）；三轮极差 84.79 s（3.85%），
  比 LA（0.85%）离散，但中位数稳定在 2200 s 量级。
- 按 judge 常量 `B(RV) = 1616.09 s`：时间分 `120 × (2B − t)/B = 76.4`，脚本分合计
  **136.4 / 180**（折合决赛 34.1 / 50）；需要再快 **1.36 倍**（`t ≤ 1616.09 s`）拿满时间分。
- 两平台对比（中位数）：RV 2202.61 s / 8 核，LA 1522.42 s / 12 核；两者 QEMU 平均 %CPU
  都只有 245%~255%，即 RV ≈ 2.5/8 核、LA ≈ 2.5/12 核 —— 并行度是首位瓶颈，且与核数增加
  不成比例，M4 应先查 TCG 下的 vCPU 同步与块 I/O 串行点。
- 日志与汇总：`venuos/logs/buildstorm-rv-virtio-mmio-20261111/`（不入库）。

## 6. 下一步 checklist

已完成：镜像格式确认（裸 ext4、无 init）、`BUILDSTORM_TOOLCHAIN ok` / `BUILDSTORM_MINIBUILD ok`、
RV 第一份 `BUILDSTORM_COMPILE ... elapsed_s=2294.82`、judge 解析通过、赛题 QEMU 配置固化为
`venuos/configs/*.toml` 与 `venuos/scripts/run-qemu.sh`。

剩余（按顺序）：

1. ~~**LoongArch 的 virtio-blk PCI 通路**~~：已完成（§5.4/§5.5），LA 用 `virtio-blk-pci` 跑出
   三轮中位数 1522.42 s、脚本分 180/180。
2. **确认判分是否传 `init=` 与磁盘类型**：镜像无 init，若判分传
   `init=/glibc/buildstorm_testcode.sh` 而内核只认 `rdinit=`，脚本不会自动运行；同时确认 2026
   是否沿用 virtio-blk（而非 nvme）。
3. **两架构各三轮取中位数**：现在只有单轮数，日志按 `venuos/logs/<阶段>-<日期>-<arch>/` 归档。
4. **性能优化**：RV 需要 1.42 倍即可拿满时间分（t ≤ 1616.09 s），先用 `cargo xtask starry perf`
   与 eBPF 探针定位热点（见 [GOALS.md](GOALS.md) M3/M4）。
