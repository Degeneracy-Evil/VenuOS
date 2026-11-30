# 环境配置

宿主：Ubuntu 26.04.1 LTS，内核 `5.4.119-19.0009.28`，179 个逻辑 CPU，内存约 1.9 TiB，
`/home` 位于 3.5 TiB overlay 上。

## 1. 已完成

除 apt 包（§2，需要 sudo）外，其余项目都在用户目录内完成，不需要 root。

| 项目 | 位置 / 版本 | 说明 |
| --- | --- | --- |
| Rust 工具链 | `nightly-2026-09-04`，rustc 1.100.0-nightly (a69a63265) | 由 `rust-toolchain.toml` 固定，本机已具备；目标 `riscv64gc-unknown-none-elf`、`loongarch64-unknown-none-softfloat`、`aarch64-unknown-none-softfloat`、`x86_64-unknown-none`、`x86_64-unknown-uefi` 均已安装 |
| `cargo-binutils` 0.4.0 | `~/.cargo/bin/rust-objcopy` 等 | `cargo xtask starry build` 生成 `.bin` 时调用 `rust-objcopy`；缺失会报 `failed to refresh ... starryos.bin` |
| musl 交叉工具链 | `~/opt/{riscv64,loongarch64,aarch64,x86_64}-linux-musl-cross` | 与项目容器同源（`arceos-org/setup-musl` 预编译包；LoongArch 用 LoongsonLab gcc 13.2.0）。版本：riscv64/aarch64/x86_64 为 gcc 11.2.1，loongarch64 为 gcc 13.2.0。内核构建脚本（如 `lwprintf-rs`）会直接调用 `${arch}-linux-musl-gcc` |
| apt 依赖包 | `qemu-system-{riscv,misc,arm,x86}` 10.2.1、`libudev-dev` 259.9、`pkg-config`、`clang`/`lld` 21.1、`cmake` 4.2.3、`ninja` 1.13.2、`e2fsprogs` 1.47.2、`dosfstools`、`fakeroot`、`cpio`、`mtools`、`build-essential`、`ripgrep` | 已安装（清单与理由见 §2）。`libudev-dev` 到位后 `venuos/env.sh` 不再使用本地垫片 |
| 调优 QEMU | `~/opt/qemu-10.0.2-stlbps/bin/qemu-system-*` | 默认：LA64 使用已测量的 STLBPS 写入修复；其余架构链接原官方二进制（§4.3） |
| 比赛同源 QEMU | `~/opt/qemu-10.0.2/bin/qemu-system-{loongarch64,riscv64,aarch64,x86_64}` | 原组委会补丁源码构建保持，发展到阶段节点后显式选择此版回归（§4.1） |
| 官方评测镜像 | `~/sdcard-rv-pub.img`、`~/sdcard-la-pub.img` | 15 032 385 536 B 裸 ext4，sha256 见 §4.2；BuildStorm 与 CAgent 的被测负载（`/work/tgoskits`、`/glibc`）都在里面 |
| Linux 基线内核 | `~/opt/src/linux-6.12.116/vmlinux`（LA，40 202 376 B）、`~/opt/src/linux-6.12.116-rv/linux-6.12.116/arch/riscv/boot/Image`（RV，22 124 032 B） | 用于在同一 QEMU、同一镜像下测 Linux 基线，流程见 `venuos/BUILDSTORM.md` §5.1 |
| 镜像缓存 | `/tmp/tgosimages/rootfs-{riscv64,loongarch64}-alpine.img.tar.xz` | tgosimages v0.0.14，sha256 已核对；两架构都已展开为 `target/axbuild/rootfs/rootfs-{riscv64,loongarch64}-alpine.img`（Alpine 3.23.6，ext4，2.9 / 2.7 GB）。官方评测镜像不走这个缓存 |

激活环境：

```sh
cd ~/Venuos
. venuos/env.sh
```

脚本只改动当前 shell 的 `PATH` / `PKG_CONFIG_PATH` / `LIBRARY_PATH` /
`TGOS_IMAGE_DOWNLOAD_DIR` / `QEMU_BIN_DIR`，不写系统目录，也不改 `~/.bashrc`。

## 2. apt 依赖包（已安装）

以下包都已装好（`dpkg -l` 可核对），保留清单与理由是为了复现宿主环境：

```sh
sudo apt update
sudo apt install -y \
  qemu-system-riscv qemu-system-misc qemu-system-arm qemu-system-x86 \
  libudev-dev pkg-config \
  build-essential cmake ninja-build clang lld \
  e2fsprogs dosfstools fakeroot cpio mtools \
  python3 python3-venv git curl wget xz-utils zlib1g-dev ripgrep
```

> Ubuntu 26.04 把 RISC-V 系统模拟器单独拆到了 `qemu-system-riscv`，而
> `qemu-system-riscv64` 这个文件名在两个包里都不存在包级依赖关系；只装
> `qemu-system-misc` 会得到 `qemu-system-loongarch64` 而没有 `qemu-system-riscv64`，
> 所以两个包都要装。实际执行时正是以 `sudo apt install -y qemu-system-riscv` 补齐的。

逐项理由：

| 包 | 用途 |
| --- | --- |
| `qemu-system-riscv` | 提供 `qemu-system-riscv64`（Ubuntu 26.04 已从 misc 包拆出） |
| `qemu-system-misc` | 提供 `qemu-system-loongarch64` 等非 x86/arm/riscv 目标；版本 1:10.2.1 |
| `qemu-system-arm` | AArch64 `virt` 目标（`qemu-system-aarch64`），用于对照与 Starry 默认示例 |
| `qemu-system-x86` | x86_64 目标，仅作交叉验证，可不装 |
| `libudev-dev` | `cargo xtask` 经 `ostool` 依赖 `libudev-sys`；装上后不再需要本地垫片 |
| `pkg-config` | `libudev-sys` 的构建脚本依赖 |
| `build-essential` `cmake` `ninja-build` | `test-suit` C 用例与部分 app 的 `prebuild.sh` |
| `clang` `lld` | BPF 程序编译与部分链接路径（仓库容器同样安装） |
| `e2fsprogs` | `debugfs` / `mkfs.ext4` / `e2fsck` / `resize2fs`，rootfs 注入、扩容与测试挂载都用到（本机已装 1.47.2） |
| `dosfstools` | `mkfs.fat`，ArceOS FAT rootfs 路径 |
| `fakeroot` `cpio` | rootfs / initramfs 注入 |
| `mtools` | FAT 镜像内容操作，部分 app 流程使用；可以不装 |
| `python3` `python3-venv` | 仓库脚本与 `scripts/test` 工具 |
| `git` `curl` `wget` `xz-utils` `zlib1g-dev` `ripgrep` | 依赖拉取、镜像解压、仓库自带工具 |

装完后自检：

```sh
qemu-system-riscv64 --version
qemu-system-loongarch64 --version
qemu-system-aarch64 --version
pkg-config --modversion libudev
```

### 2.1 QEMU 版本差异

仓库文档与 CI 容器固定 QEMU **11.1.1**，apt 提供 **10.2.1**，评测环境是 **10.0.2 + LoongArch 补丁**。
本分支默认使用自建的官方同源 10.0.2（§4.1），apt 版本只留作交叉对照。若某次数据要和 CI 对齐，
再换用容器镜像：

```sh
docker pull ghcr.io/rcore-os/tgoskits-container:latest
docker run -it --rm -v "$PWD":/workspace -w /workspace ghcr.io/rcore-os/tgoskits-container:latest
```

## 3. 常用命令

```sh
. venuos/env.sh

# 构建
cargo xtask starry build --arch riscv64
cargo xtask starry build --arch loongarch64

# 根文件系统
cargo xtask starry rootfs --arch riscv64
cargo xtask starry rootfs --arch loongarch64

# 运行
cargo xtask starry qemu --arch riscv64
cargo xtask starry qemu --arch loongarch64

# 板级配置、应用、测试、性能
cargo xtask starry defconfig qemu-riscv64
cargo xtask starry app qemu -t ebpf/sched_trace --arch riscv64
cargo xtask starry test qemu --arch riscv64
cargo xtask starry perf --arch riscv64 --case boot
```

静态检查按仓库约定使用项目入口，不要直接调 `cargo clippy`：

```sh
cargo xtask clippy --package starry-kernel
```

## 4. 已知环境坑

- **GNU tar 1.35 在本沙箱深层目录创建时报 `Function not implemented`。** 解压大归档请用
  `python3 -c "import tarfile;tarfile.open(...).extractall(...,filter='tar')"`，本项目已用该方式
  完成仓库导入与工具链解压。
- **`git archive | tar -x` 同样会失败。** 如需重新导入上游树，先 `git archive -o /tmp/x.tar`，
  再用 Python 解压。
- **`timeout ... cargo xtask starry qemu` 会留下孤儿 QEMU 进程。** `timeout` 只杀 cargo，
  `qemu-system-*` 是它的子进程，被杀后会被 init 收养并继续跑（本轮清理了 3 个这样的进程，
  各占约 270 MiB RSS）。脚本化运行请用 `venuos/scripts/run-qemu.sh`（`timeout` 直接管 QEMU），
  发现残留时 `pkill -f qemu-system-` 清理。
- **GitHub 直连很慢（约 30 KB/s）。** release 资源可用代理前缀，例如
  `https://ghfast.top/https://github.com/...`（实测 1–4 MB/s）。`axbuild` 首次拉取镜像注册表
  （`raw.githubusercontent.com`）可能超时并重试，缓存命中后不影响后续流程。

## 4.1 官方评测用 QEMU（10.0.2 + LoongArch 补丁）

比赛评测环境自建 QEMU，版本与发行版 apt 包不同，为消除这一个变量，我在本机重建了同一份源码：

```sh
python3 -c "import tarfile;tarfile.open('/home/wzy/os-contest-image/qemu-10.0.2-la-patchJuly142025.tar.xz').extractall('$HOME/opt/src',filter='tar')"
cd ~/opt/src/qemu-10.0.2-la-patchJuly142025
./configure --prefix=$HOME/opt/qemu-10.0.2 \
  --target-list=loongarch64-softmmu,riscv64-softmmu,aarch64-softmmu,x86_64-softmmu \
  --enable-slirp --disable-docs --disable-werror
make -j96 && make install
```

一处必要修改：`subprojects/dtc/meson.build` 的 `default_options: 'werror=true'` 改成 `'werror=false'`。
宿主 GCC 15 会把 libfdt 的 `-Wdiscarded-qualifiers` 当错误（`fdt_overlay.c:461/471`），而 QEMU 的
`--disable-werror` 管不到这个子项目。只放宽告警，不改变生成代码。

产物：`~/opt/qemu-10.0.2/bin/qemu-system-{loongarch64,riscv64,aarch64,x86_64}`。
该前缀保留为比赛版本，日常默认已切换到第 4.3 节的调优版本。`venuos/scripts/run-qemu.sh` 接受 `QEMU_BIN_DIR` 显式覆盖。

## 4.2 官方评测镜像（已就位）

| 文件 | 大小（解压后） | sha256 |
| --- | --- | --- |
| `~/sdcard-rv-pub.img`（源 `sdcard-rv-pub.img.gz`） | 15 032 385 536 B | `d74e436522f5946ca17280a7a25f17dbb6604b71fe675bb8a021ce8e849b334c` |
| `~/sdcard-la-pub.img`（源 `sdcard-la-pub.img.gz`） | 15 032 385 536 B | `d1410544e677e11efb1c240be6ffb201c89d6de58c9675e73314a696e4cefdc5` |

裸 ext4（无分区表），根下有 `/glibc`（测例脚本与 busybox/agent_lite/simple_llm_server）、
`/work/tgoskits`（被测源码）、`/root/.cargo`、`/root/.rustup`（nightly-2026-05-28）。
镜像内**没有 init**，启动后需要我们用串口或 `init=` 启动测例脚本。

官方 QEMU 接线（与 evilos / MossOS 的记录一致）：RV64 `virtio-blk-device`（virtio-mmio），
LA64 `virtio-blk-pci`；`-snapshot`；内存 8 GiB；核数 8 / 12。

## 4.3 调优默认模拟器

从 2026-11-30 起，后续日常开发与性能调优使用 `~/opt/qemu-10.0.2-stlbps/bin`。LA64 的真实文件是三轮 [BuildStorm 修复对照](BUILDSTORM-STLB-20261130.md) 使用的 fixed 二进制，SHA-256 为 `7c5de24013ee5c62357fb316648a33020e2df3bcfc4cea1622c6d9da4826ffc4`；RV64 仍链接比赛版本，SHA-256 为 `fd06fc48621ee070a0ab32425c636616a3da7e5e2c875012f3b02ab57a694704`。AArch64／x86_64 也链接原安装；`share/qemu` 链接比赛安装的 ROM 目录，避免新前缀丢失设备 ROM。

本机独立安装可按以下命令恢复。恢复前先依据上面的 SHA-256 核对 fixed 输入；大二进制不提交 Git，补丁和构建方式已在 BuildStorm 报告中保存。

```bash
mkdir -p "$HOME/opt/qemu-10.0.2-stlbps/bin" "$HOME/opt/qemu-10.0.2-stlbps/share"
install -m 755 venuos/logs/buildstorm-stlb-20261130/qemu-fixed-la64 \
  "$HOME/opt/qemu-10.0.2-stlbps/bin/qemu-system-loongarch64"
for arch in riscv64 aarch64 x86_64; do
  ln -s "$HOME/opt/qemu-10.0.2/bin/qemu-system-$arch" \
    "$HOME/opt/qemu-10.0.2-stlbps/bin/qemu-system-$arch"
done
ln -s "$HOME/opt/qemu-10.0.2/share/qemu" "$HOME/opt/qemu-10.0.2-stlbps/share/qemu"
```

`venuos/env.sh` 导出 `QEMU_BIN_DIR` 并将所选目录放在 PATH 最前，供 `cargo xtask` 使用；`run-qemu.sh` 未显式覆盖时也选择这个前缀，`buildstorm-baseline.py::freeze` 为新实验冻结所选 QEMU 路径与摘要。历史 manifest、归档驱动及其原模拟器不改写，复现历史结果时按原输入执行。安装清单见 [installation.json](results/qemu-default-20261130/installation.json)。

阶段比赛版本回归使用单独的结果目录，并在激活环境之前明确选择原前缀；不要将调优版与比赛版样本混算中位数。同架构 Linux 和 Venuos 在各自对照中必须使用同一模拟器，核数与内存另按该实验口径固定。

```bash
# Stage regression against competition QEMU.
export QEMU_BIN_DIR="$HOME/opt/qemu-10.0.2/bin"
. venuos/env.sh

# Return to daily tuning.
unset QEMU_BIN_DIR
. venuos/env.sh
```

本约定只改变后续新实验的默认选择；比赛核数仍为 RV64 8 核／LA64 12 核，等核诊断可显式使用 12 核。RV64 的 Svvptc 开关仍由具体实验参数明确记录，不能只从目录名称推断。

## 5. 验证记录（2026-11-09）

### 5.1 工具版本

| 工具 | 版本 | 检查命令 |
| --- | --- | --- |
| QEMU（默认） | 10.0.2（自建，官方评测同源） | `~/opt/qemu-10.0.2/bin/qemu-system-riscv64 --version` |
| QEMU（apt 对照） | 10.2.1（Debian 1:10.2.1+ds-1ubuntu3.3） | `qemu-system-loongarch64 --version` |
| Linux 基线内核 | 6.12.116（LA `vmlinux`、RV `Image`） | `venuos/BUILDSTORM.md` §5.1 |
| CMake | 4.2.3 | `cmake --version` |
| Ninja | 1.13.2 | `ninja --version` |
| clang / LLD | 21.1.8 | `clang --version`、`ld.lld --version` |
| libudev（pkg-config） | 259 | `pkg-config --modversion libudev` |
| 内核构建链 | rustc 1.100.0-nightly (a69a63265 2026-09-03)，nightly-2026-09-04 | `rustc --version` |

关于 `-V`：`ninja -V` 和 `clang -V` 都不是版本开关，报错属正常。

- `ninja` 只有 `--version`（和 `-v/--verbose`、`-C`、`-f` 等），`-V` 会被当作非法短选项；
- `clang` 的 `-V` 是"接受一个值"的选项，因此报 `argument to '-V' is missing`；版本用 `--version`。

### 5.2 端到端运行（RISC-V64 / LoongArch64，QEMU 10.2.1）

以下检查都在本机实际执行并通过，日志在 `/tmp/venuos-{rv,la}-*.log`（按第 6 节规范应另行归档）：

| 检查 | 命令 | RISC-V64 | LoongArch64 |
| --- | --- | --- | --- |
| 内核启动 | `cargo xtask starry qemu --arch <arch>` | 到 `root@starry:~#`；DHCP `10.0.2.15/24`；`Initialized 13 tracepoints` | 同左，`platform = acpi`（UEFI 动态平台） |
| guest gcc 工具链 | `cargo xtask starry app qemu -t gcc --arch <arch>` | `=== total: 24 passed, 0 failed ===`、`GCC TEST PASSED` | `=== total: 24 passed, 0 failed ===`、`GCC TEST PASSED` |
| guest eBPF 链路 | `cargo xtask starry app qemu -t ebpf/sched_trace --arch <arch>` | `SCHED_TRACE_PASS: 45449 records, 14 distinct next tids` | `SCHED_TRACE_PASS: 71197 records, 14 distinct next tids` |

`gcc` 用例在 guest 内执行 `apk add gcc musl-dev binutils` 后真实编译并运行 C 程序，覆盖多文件
编译、fork/pipe/waitpid、execve、mmap、flock、`-D` 宏与 `-lm` 链接；`ebpf/sched_trace` 是 aya
程序，验证 tracepoint 附着、`BPF_PROG_LOAD`、ringbuf 读取整条链路。

eBPF 这一轮同时暴露了内核缺口，对后续 BCC 计划是关键输入：

```text
bpf: unsupported command BPF_BTF_LOAD
bpf: unsupported command BPF_LINK_CREATE
bpf map type BPF_MAP_TYPE_CPUMAP not implemented
bpf map type BPF_MAP_TYPE_DEVMAP not implemented
```

即：BTF 与 `BPF_LINK_CREATE` 未实现，`CPUMAP`/`DEVMAP` 未实现。aya 能自动退回
`perf_event_open` + `PERF_EVENT_IOC_SET_BPF` 路径，所以样例仍然通过；BCC 也走这条旧路径，
但它可能先探测 BTF/LINK，需要在 M2 里实测。

### 5.3 赛题口径验证（8 核 8 GiB / 12 核 8 GiB）

仓库内的 QEMU 配置仍是 1 核、512 MiB（`smp = 1`，可用内存 256 MiB），因此我用相同内核与
已生成的镜像手工覆盖了赛题配置，并在 guest 内读取 `/proc` 与 sysfs 取证：

| 平台 | 关键参数 | guest 内观察 |
| --- | --- | --- |
| RISC-V64 | `-smp 8 -m 8G` | `nproc` = 8、`grep -c ^processor /proc/cpuinfo` = 8、`/sys/devices/system/cpu/online` = `0-7`、`MemTotal: 8342880 kB` |
| LoongArch64 | `-smp 12 -m 8G` | `nproc` = 12、`/sys/devices/system/cpu/online` = `0-11`、`MemTotal: 8349791 kB` |

结论：基线提交在赛题口径下可以启动、SMP 全部核上线、8 GiB 内存识别正确。QEMU 侧以
`-snapshot` 挂载 rootfs，不写回镜像。

复现方式（内核与 ESP/initramfs 由 `cargo xtask starry build` 生成；LoongArch 需要
`cargo xtask ovmf` 缓存的 `code.fd`，我把它拷到临时目录再用）：

```sh
qemu-system-riscv64 -machine virt -m 8G -smp 8 -nographic -cpu rv64 \
  -device nvme,drive=disk0,serial=tgoskits,max_ioqpairs=64,msix_qsize=65 \
  -drive id=disk0,if=none,format=raw,file=target/axbuild/rootfs/rootfs-riscv64-alpine.img,snapshot=on \
  -device virtio-net-pci,netdev=net0 -netdev user,id=net0 \
  -kernel target/riscv64gc-unknown-none-elf/release/starryos.bin \
  -initrd target/riscv64gc-unknown-none-elf/release/starryos.initramfs.cpio
```

要非交互取证，可以在启动后往 stdin 送命令（QEMU `-nographic` 把 stdin 当串口）：

```sh
( sleep 45; printf 'nproc\nhead -2 /proc/meminfo\n'; sleep 25 ) | qemu-system-riscv64 ...
```

### 5.4 当前状态

已从"能启动"推进到"能跑官方负载"（细节见 [BUILDSTORM.md](BUILDSTORM.md) §5.2）：

| 项 | RISC-V64 | LoongArch64 |
| --- | --- | --- |
| 官方镜像 + 官方 QEMU 启动 | 通过 | 通过（`nvme`）；官方 `virtio-blk-pci` 接线仍失败 |
| guest 内 official 脚本（`buildstorm_testcode.sh`） | `TOOLCHAIN ok`、`MINIBUILD ok`、`COMPILE elapsed_s=2294.82` | 未跑：等 virtio-blk PCI 通路 |
| Linux 6.12.116 同口径基线 | `elapsed_s=594.78` | 内核可启动，测例未跑 |

仍未验证：

- **多核功能与性能**：只证明赛题口径能启动、核与内存可见；调度正确性、锁竞争、页缓存并行度
  尚无测试，优化的第一步是用 `cargo xtask starry perf` + eBPF 探针取证据。
- **BCC**：只有 aya（预编译 BPF 对象）跑通，BCC 的 guest 内 `clang -target bpf` + libbpf 链路未验证，
  基线已知缺 `BPF_BTF_LOAD`、`BPF_LINK_CREATE`、`CPUMAP`、`DEVMAP`。
- **三轮中位数**：现有 BuildStorm 数据是单轮，不能当稳定基线。
- **LoongArch 官方接线**：`virtio-blk-pci` 需要补 PCI transport（M3.5）。
- **`init=` 启动参数**：官方镜像无 init，内核目前只认 `rdinit=`；判分若传 `init=` 需补支持。
- `x86_64` / `aarch64` 目标、实体板卡路径、Axvisor 路径未验证，也不在近期目标内。
