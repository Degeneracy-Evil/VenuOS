# 环境配置

宿主：Ubuntu 26.04.1 LTS，内核 `5.4.119-19.0009.28`，179 个逻辑 CPU，内存约 1.9 TiB，
`/home` 位于 3.5 TiB overlay 上。

## 1. 已完成（本轮实际执行，无需 sudo）

| 项目 | 位置 / 版本 | 说明 |
| --- | --- | --- |
| Rust 工具链 | `nightly-2026-09-04`，rustc 1.100.0-nightly (a69a63265) | 由 `rust-toolchain.toml` 固定，本机已具备；目标 `riscv64gc-unknown-none-elf`、`loongarch64-unknown-none-softfloat`、`aarch64-unknown-none-softfloat`、`x86_64-unknown-none`、`x86_64-unknown-uefi` 均已安装 |
| `cargo-binutils` 0.4.0 | `~/.cargo/bin/rust-objcopy` 等 | `cargo xtask starry build` 生成 `.bin` 时调用 `rust-objcopy`；缺失会报 `failed to refresh ... starryos.bin` |
| musl 交叉工具链 | `~/opt/{riscv64,loongarch64,aarch64,x86_64}-linux-musl-cross` | 与项目容器同源（`arceos-org/setup-musl` 预编译包；LoongArch 用 LoongsonLab gcc 13.2.0）。版本：riscv64/aarch64/x86_64 为 gcc 11.2.1，loongarch64 为 gcc 13.2.0。内核构建脚本（如 `lwprintf-rs`）会直接调用 `${arch}-linux-musl-gcc` |
| libudev 本地垫片 | `~/.local/libudev-shim/` | 宿主只装了 `libudev.so.1`，没有 `libudev-dev`。垫片提供 `libudev.pc` 和 `libudev.so` 符号链接，让 `cargo xtask` 能链接。装上 `libudev-dev` 后 `venuos/env.sh` 会自动不再使用它 |
| 镜像缓存 | `/tmp/tgosimages/rootfs-{riscv64,loongarch64}-alpine.img.tar.xz` | tgosimages v0.0.14，sha256 已核对；RISC-V 侧已展开为 `target/axbuild/rootfs/rootfs-riscv64-alpine.img`（Alpine 3.23.6，ext4，2.9 GB） |

激活环境：

```sh
cd ~/Venuos
. venuos/env.sh
```

脚本只改动当前 shell 的 `PATH` / `PKG_CONFIG_PATH` / `LIBRARY_PATH` /
`TGOS_IMAGE_DOWNLOAD_DIR`，不写系统目录，也不改 `~/.bashrc`。

## 2. 待安装包

需要 sudo，我尚未执行（按你的要求只给出清单）：

```sh
sudo apt update
sudo apt install -y \
  qemu-system-misc qemu-system-arm qemu-system-x86 \
  libudev-dev pkg-config \
  build-essential cmake ninja-build clang lld \
  e2fsprogs dosfstools fakeroot cpio mtools \
  python3 python3-venv git curl wget xz-utils zlib1g-dev ripgrep
```

逐项理由：

| 包 | 用途 |
| --- | --- |
| `qemu-system-misc` | Ubuntu 26.04 里 RISC-V64 与 LoongArch64 系统模拟器都在这个包（`qemu-system-riscv64`、`qemu-system-loongarch64`）；版本 1:10.2.1 |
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

仓库文档与 CI 容器固定 QEMU **11.1.1**，apt 提供 **10.2.1**。日常开发与功能排查用 apt 版本足够；
若某次性能数据要和线上评测或 CI 对齐，需要换用容器镜像或自行编译 11.1.1：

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
- **GitHub 直连很慢（约 30 KB/s）。** release 资源可用代理前缀，例如
  `https://ghfast.top/https://github.com/...`（实测 1–4 MB/s）。`axbuild` 首次拉取镜像注册表
  （`raw.githubusercontent.com`）可能超时并重试，缓存命中后不影响后续流程。
