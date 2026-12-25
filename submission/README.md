# 比赛提交分支

本分支用于同步到比赛 GitLab，采用单快照（orphan）历史以绕开仓库体积限制；
完整开发历史和证据材料保留在 GitHub `main`/开发分支，不在这里。

提交构建环境固定为评测镜像预装的 Rust `nightly-2025-05-20`，不再触发
`nightly-2026-09-04` 的下载；`rust-toolchain.toml` 只保留 `rust-src` 组件，
不请求任何额外 target 或 llvm-tools。Cargo.lock 与源码兼容性补丁使该旧工具链
可以完成两个内核的构建。

相对 `main` 的完整改动地图和以后从 `main` 同步的步骤见
[MAIN_SYNC_GUIDE.md](MAIN_SYNC_GUIDE.md)；评测分数记录见
[eval/README.md](eval/README.md)。

## 目录约定

- `Makefile`：入口目标 `make all` 直接调用 `cargo build` 构建两个 ELF，并复制到
  根目录 `kernel-rv` 和 `kernel-la`，随后用 `submission/patch-elf.py` 修正
  QEMU 直接启动所需的物理加载地址与入口。不再经过 `cargo xtask`（旧 Cargo 不支持
  `-Z json-target-spec`，且可避免编译 xtask/axbuild/ostool 的大量 2026 依赖）。
  默认使用 `CARGO_PROFILE_RELEASE_LTO=fat`、
  `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1`、`CARGO_PROFILE_RELEASE_DEBUG=0`。
  从较早的 main 同步时，按内核清单是否提供 Minshall 特性选择网络开关。
- `submission/ltp-runner/` 由同一 Rust 工具链和目标描述构建，仅依赖 core。
  Makefile 用 `VENUOS_LTP_RUNNER` 向内核构建脚本传递客体 ELF 的位置。独立构建
  内核时如未提供此变量，仍能用原来的 BusyBox 包装脚本启动。
- `submission/cargo-config.toml`：提交构建专用 Cargo 配置（可见副本，评测 clone
  过滤隐藏目录后由 `Makefile` 复制到 `.cargo/config.toml`）。包含
  `incompatible-rust-versions = "fallback"` 以及两个目标的 release rustflags：
  PIE 链接、`-Zstack-protector=strong`、`-Cdebuginfo=0 -Cstrip=debuginfo`，
  以及旧工具链需要的 `-Zcrate-attr=feature(ip_from)` /
  `-Zcrate-attr=feature(atomic_try_update)`。
- `submission/old_toolchain.patch`：相对主分支源码的旧工具链兼容补丁，由
  `sync_submission.py` 在同步后应用。
- `submission/branch.patch` 在 `old_toolchain.patch` 之后应用，包含运行器、
  挂载和 cgroup v1、文件锁、进程统计、调度、I/O 与部分内存管理优化以及
  QEMU 直启兼容。icount 分支独有的内存管理实现与 main 有差异，重放范围和
  限制见 [MAIN_SYNC_GUIDE.md](MAIN_SYNC_GUIDE.md)。
- `submission/Cargo.lock`：与当前提交树兼容的锁定文件（`printf-compat 0.2.1`、
  `lwprintf-rs 0.3.2`、本地 patch 的 `kbpf-basic` 等）；同步时直接复制为根
  `Cargo.lock`，不再使用主分支的新版本锁文件。
- `venuos/patches/kbpf-basic/`：分支自带的 `kbpf-basic 0.6.0` 补丁副本，改用
  `printf-compat 0.2.1` 和旧 `VaList::as_va_list()` API。
- `submission/sync_submission.py`：从主开发分支重新生成本分支并应用上述裁剪。
- `.gitignore`：分支自有的构建产物忽略规则（`target/`、`kernel-rv`、
  `kernel-la`、`.cargo/` 等）。
- `submission/eval/`：评测分数提取脚本、`history.md`/`history.csv` 和逐次评测
  的详细报告；原始结果和源码 zip 不入库。
- `submission/MAIN_SYNC_GUIDE.md`：分支改动地图、从 `main` 同步流程和
  `branch.patch` 重建方法。
- 其余目录仅包含编译 `starryos` 所需工作区依赖闭包、对应配置和
  `venuos/patches` 补丁源码；隐藏目录、文档/图片、apps、benchmarks、
  test-suit 和结果归档均已移除。

## 评测启动与测试运行

- `submission/patch-elf.py`：内核以 PIE 链接在高虚拟地址；评测的
  `qemu-system-* -kernel kernel-*` 依据 ELF 程序头的物理地址加载并跳到入口。
  脚本把 RV64 的物理加载地址改为 `0x80200000`、LA64 改为 `0x200000`，并同步
  入口地址。缺少这一步时 RV64 会报
  `No enough memory to place DTB after kernel/initrd`，LA64 会在高地址跳转后
  无输出直到超时。
- 评测测试盘是完整的 4G 原始 ext4 镜像（无分区表）。启动时的自动根扩容会在
  完整镜像上进入维护/刷盘路径；评测容器里该路径返回 I/O 错误，随后布局重校验
  返回 `OperationNotSupported`，使 `fs/ax-fs-ng/src/root/mod.rs` 在启动阶段
  panic，所有测试组都没有输出。现在对无分区表的 raw 根先通过只读 ext4 会话
  比较文件系统大小与设备容量，已经占满就跳过自动扩容直接挂载；即使扩容失败，
  布局重校验失败也不再中止根挂载，而是尝试挂载扩容前的文件系统。
- 跳过扩容后的评测（提交 `9150f6c8`）显示普通挂载仍在约 74 秒后以
  `failed to flush block cache while dropping device: Io` 和
  `failed to prepare disk root: Io` 失败。评测机每次先把刚复制/解压出的 4G
  测试镜像交给 QEMU，宿主机还在后台回写这些新页；ext4 挂载收尾的
  journal/superblock 同步会发出 virtio-blk flush，QEMU 的 `fdatasync` 可能
  阻塞超过块层 30 秒请求超时，于是把宿主机回写延迟误判成设备 I/O 错误。
  该测试镜像只服务本次 QEMU 运行，不需要跨重启持久化，因此 `virtio-blk` 的
  主机 flush barrier 改为 advisory：块缓存仍把脏数据写回设备，但不再等待
  宿主机 fsync；NVMe 和其他块设备保持原有 flush 语义。
- 包含以上挂载修复的提交 `e4a5a96b` 已正常完成平台评测（2026-12-20，状态
  `Accpted`，总分 `1716.5955146357119`，评测耗时约 2 小时 6 分 37 秒）。
  分数和逐测试点结果见 [eval/history.md](eval/history.md)。
- iCount 适配后的提交 `fbbf4bf6` 于 2026-12-21 完成平台评测（`Accpted`，总分
  `1891.6890997823898`，评测耗时约 1 小时 43 分 48 秒），四个 libc/架构列均获得
  分数；完整明细见 [eval/runs/2026-12-21-223417-fbbf4bf6.md](eval/runs/2026-12-21-223417-fbbf4bf6.md)。
- iCount 下 `SCHED_DEADLINE` 在 switch-out 窗口 replenish 的 panic 由
  `fa33a463` 和 `9166d95c` 修复；本地放宽 LTP 预算的完整 RV 验证跑完
  glibc 2840 例、musl 2820 例，两轮 LTP 均 `rc=0`，未再出现 panic。提交
  `9166d95c` 于 2026-12-23 完成平台评测（`Accpted`，总分
  `1853.6000724719431`，较上一轮 `fbbf4bf6` 下降约 38.09 分，差异主要集中在
  LTP 四项）；分数和阶段结论见 [eval/README.md](eval/README.md) 与
  [eval/runs/2026-12-23-054108-9166d95c.md](eval/runs/2026-12-23-054108-9166d95c.md)。
- someboot 的 LoongArch `-kernel` 直启路径会收到 QEMU 构造的最小 EFI 系统表
  （只有内存映射与 FDT 配置表，Boot/Runtime Services 为空）。该路径只读取配置
  表并设置 FDT，不把它当作可调用的 UEFI；同时避免把空指针归一化到 direct map。
  关机使用 FDT 中的 `syscon-poweroff` 节点。
- StarryOS 在根文件系统中发现 `/glibc/busybox` 或 `/musl/busybox` 时，会以镜像中
  的 busybox 作为 init：先复制一份 busybox 到 `/bin` 并补齐 applet 链接，避免
  测试 chmod 自己的 libc 目录时把 init shell 一起弄坏；按测试组顺序串行运行
  glibc 与 musl 两套 `*_testcode.sh`。运行时把 `/lib`、`/lib64`、`/usr/lib`、
  `/usr/lib64` 指向当前 libc 的 `lib` 目录并导出 `LD_LIBRARY_PATH`（LoongArch
  的 glibc loader 默认只搜索 `/usr/lib64`），为 musl 补上 `ld-musl-*`（含 RISC-V
  的 `-sf` soft-float 变体）到 `libc.so` 的链接（`/musl/basic` 的静态 PIE 用例
  还需要 glibc loader），把
  `ltp/testcases/bin` 加入 `PATH` 并
  设置 `LTPROOT`，同时修正镜像中 `basic/run-all.sh` 缺少执行位的问题。测试覆盖
  镜像中全部 12 个测试组（含 `unixbench` 和 `LTP`）。普通测试组超时 600s、
  lmbench 1800s、unixbench 900s；
  LTP 整组 1200s。单例由单独 session 中的监督进程启动，8s 后向用例发送
  SIGTERM、12s 后发送 SIGKILL。用例保留调用 setsid 和 setpgid 的能力。
  原生监督进程使用单调时钟和 pidfd 等待，取不到 pidfd 时轮询 wait4，按
  wait 状态返回退出码。无解释器声明的可执行文本在 ENOEXEC 时交给 /bin/sh。
  监督进程用 PR_SET_CHILD_SUBREAPER 接管孤儿。正常退出后最多等 100ms
  收齐子进程输出，且不超过原 TERM 时点。异常清理后再限时回收僵尸进程。
  普通 /bin/sh 脚本继续用 BusyBox ash。辅助脚本和缺少监督程序时走 shell 路径。
  仅在平铺、无参数启动时，6 个 cgroup 回归辅助脚本在 1 秒后接收 USR1，
  两个 cgroup 常驻程序、`fork_exec_loop`、`cpuhotplug_do_disk_write_loop`、
  `cpuhotplug_do_spin_loop`、`fs_racer_dir_test.sh` 和 `fs_racer_file_list.sh`
  在 1 秒后接收 TERM。后两者使用独立工作目录，避免递归遍历根目录。
  包装脚本保留实际退出码，父测试自行启动的工作进程
  仍由父测试控制。清理时核对 session 并限次复查残留进程，从子挂载开始卸载
  `/tmp` 下的测试挂载，再释放 loop 设备，确认临时目录下没有挂载后才递归删除。
  组超时后额外等待 20s 让孤儿清理完成，避免 1G 内存下 LTP 用例泄漏
  tmpfs/进程导致内核分配失败 panic；超时后仍补发对应 `END` 标记，最后执行
  `poweroff -f`。这样可避免 RISC-V 上 lmbench 被 300s 截断，也可跳过会等待
  `/dev/ttyS0` 密码输入的 LTP 用例。
- `drivers/ax-driver` 的 PCI `interrupt-map` 解析同时接受 QEMU 10.0.2 的旧
  6-cell 布局（父中断单元缺少触发类型 cell）和 QEMU 10.2+ 的 7-cell 布局，避免
  评测镜像 QEMU 在 LoongArch PCI 探测阶段因 `Option::unwrap()` panic。

## 2025-05-20 语言/标准库不兼容与处理

在 `nightly-2025-05-20`（rustc 1.89.0-nightly，2025-05-19 构建）上验证并修复：

1. **`core::io` BorrowedBuf/Cursor API 变化**：旧版没有 `core_io` 和
   `borrowed_buf_init` feature；`BorrowedBuf<'data>`/`BorrowedCursor<'a>` 不带
   `u8` 泛型参数，没有 `.is_init()` / 无参 `.set_init()`，
   `.ensure_init()` 返回 `&mut Self` 而不是切片，也没有 `.advance_checked()`。
   `old_toolchain.patch` 中改为旧 API，并在 axio/kernel/fs/vm/ax-net 增加
   `maybe_uninit_slice`，在 axio 增加 `unsigned_signed_diff`。
2. **`cfg_select!` 宏不存在**：`axcpu`、`axhal`、`someboot` 中的 `cfg_select!`
   全部改写为等价 `#[cfg(...)]` 分支（仅在本次 RV64/LA64 目标约束下验证）。
3. **C-variadic 尚未稳定**：`drm-kapi`、`kdrm-core`、`starry-kernel`、`ax-std`
   增加 `#![feature(c_variadic)]`。
4. **`core::ffi::VaList` 旧 API**：旧版是 `VaList<'a, 'f>` 包装类型，变参参数是
   `VaListImpl` 需 `.as_va_list()`。修改了 `drm-kapi/src/print.rs`、
   `StarryOS/kernel/src/kmod/kprint.rs`；第三方 crate 固定为
   `printf-compat 0.2.1`（旧 VaList API）、`lwprintf-rs 0.3.2`（旧
   `as_va_list()` API 且带 `set_arch_flags`），并给 `kbpf-basic 0.6.0`
   打补丁改用旧 API。`lwprintf-rs 0.3.0` 缺少 C 交叉编译 ABI 参数
   （RISC-V 缺 `-mabi=lp64d`、LoongArch 缺 `-msoft-float`），会导致 C 目标文件
   浮点 ABI 与 Rust 目标不一致；`0.3.2` 修复了这一点，并关闭浮点格式支持。
   另在 `kprint.rs` 保留了导出的 `strcpy` 兼容实现作为防御。
5. **LoongArch 不支持 `"efiapi"` ABI**：旧 rustc 拒绝该 ABI 字符串，
   `someboot` 的 EFI 入口/回调改为 `extern "C"`（RV64/LA64 的 EFIAPI 即 C ABI）。
6. **其他旧工具链差异**：`smoltcp 0.13.1` 使用 `Ipv4Addr::from_octets` 等需
   `ip_from`，且声明 rust-version 1.91，因此使用 `--ignore-rust-version` 和
   `-Zcrate-attr=feature(ip_from)`；`ax-task`/`ax-block`/`rsext4` 使用
   `Atomic*::try_update`，用 `-Zcrate-attr=feature(atomic_try_update)`；
   旧 rustc 的目标 JSON 需要 `"target-pointer-width": "64"`（字符串）；
   提交构建不再添加 `-D warnings`，避免旧编译器新增告警导致失败（如
   `kdrm-core` 的未使用赋值告警）。

## 验证结果（2025-05-20）

在本地用 `nightly-2025-05-20` 清理 `target` 后执行 `make all`：

- 退出码 0，两个 ELF 均成功链接：`kernel-rv` 19 MiB、`kernel-la` 16 MiB；
- 20 核机器上实际挂钟时间约 106 s，峰值 RSS 约 1.61 GiB；
- 本地没有真实 musl 交叉工具链，测试用 clang sysroot 垫片代替，评测镜像自带的
  `/opt/*-musl-cross` 直接可用；构建不再依赖 `cargo-binutils`/`rust-objcopy`
  （Makefile 只产出评测要求的 ELF，不生成 `.bin`/AXBT 映射）。

## 后续同步主分支

在本分支工作树中执行（本地仓库需能访问 `main`）：

```sh
git switch submission
python3 submission/sync_submission.py --source main --commit
git push eduxiji submission:main
```

脚本按 `tg-xtask` 与 `starryos` 的路径依赖闭包重新计算保留目录，重写
根 `Cargo.toml` 的 `members` 列表，生成根 `rust-toolchain.toml`，复制提交锁文件，
并依次应用 `submission/old_toolchain.patch` 和 `submission/branch.patch`。
若主分支依赖/源码发生变化，需要同步更新 `submission/Cargo.lock`、
`submission/old_toolchain.patch`、`submission/branch.patch` 和
`venuos/patches/kbpf-basic/`。不执行 `git merge main`，因此不需要处理无关历史合并
和删除文件回流；上表列出的分支自有文件会自动保留，普通上游文件上的分支改动必须
进入两个补丁之一，否则会被同步覆盖。详细步骤、冲突处理和 `branch.patch` 重建方法
见 [MAIN_SYNC_GUIDE.md](MAIN_SYNC_GUIDE.md)。
