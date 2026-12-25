# submission 分支维护与从 main 更新指南

本文件说明 `submission` 分支相对 `main` 做了哪些事，以及 `main` 更新后如何把
上游改动同步进来。构建细节和每个测试组的具体行为见同目录的
[README.md](README.md)，评测分数记录见 [eval/README.md](eval/README.md)。

## 1. 分支模型

`submission` 是比赛提交用的孤立（orphan）快照分支：它和 `main` 没有合并基线，
因此不能直接 `git merge main`，也不能用 `git diff main...submission` 查找共同
祖先。

- 本指南编写时的快照基线是 `main` 的 `cc196f88`（2026-11-30）。
- 截至 2026-12-20，`main` 已合入三个通用修复（PCI、根挂载和 virtio-blk
  flush，见 2.4-2.5，最新为 `112c4f48`）；快照分支本身仍停留在旧基线，因此
  两边可以通过下面的补丁机制重新对齐。
- 构建分支时的快照提交是 `3abcca35`。
- 日常更新通过 `submission/sync_submission.py --source main` 重新生成快照，
  而不是 merge。
- 平台下载的源码 zip、`评测结果.txt` 以及本地测试镜像都不提交到本分支；
  分支只保留编译和提交所需的源码、构建脚本、补丁和少量记录。

同步脚本会删除工作树中除 `.git` 外的所有内容，再从 `main` 的依赖闭包重新生成。
因此，分支改动只能放在以下位置，其他位置的文件改动会在同步时丢失：

| 位置 | 作用 |
| --- | --- |
| `Makefile`、`submission/`、`venuos/patches/kbpf-basic/`、`.gitignore` | 分支自有文件，同步脚本在重建前后原样保留 |
| `submission/old_toolchain.patch` | `nightly-2025-05-20` 工具链兼容改动，脚本会自动应用 |
| `submission/branch.patch` | QEMU 直启、比赛运行器、文件锁参数校验、共享挂载传播和 cgroup v1，脚本会自动应用 |
| 同步脚本自身改写的内容 | 根 `Cargo.toml` 的 workspace members、`rust-toolchain.toml`、`Cargo.lock` |

**重要规则：**如果修改了 `main` 中的源码文件（即上表之外的普通源码），必须先把改动
upstream 到 `main`，或者把它加入 `submission/branch.patch`；否则下一次同步会覆盖它。
同步后再检查 `git show --stat HEAD` 和下面的“验证清单”。

## 2. 相对 main 做了哪些事

下列改动中，通用 bug 修复已经 upstream 到 `main`；比赛专属的 QEMU 直启、
测试运行器和构建适配仍只在 `submission` 分支。

### 2.1 裁剪快照与构建入口（`3abcca35`、`ac8baa66`）

- `sync_submission.py` 从 `xtask` 和 `os/StarryOS/starryos` 的路径依赖闭包生成
  裁剪快照，保留两个内核构建所需的 crate、目标 JSON、配置文件，以及
  `venuos/patches/kbpf-basic` 的唯一补丁副本。
- 评测克隆会过滤隐藏文件和目录，因此 Cargo 配置放在可见的
  `submission/cargo-config.toml`，`Makefile` 构建时复制到 `.cargo/config.toml`；
  根目录的 `.gitignore` 只忽略构建产物。
- `Makefile` 的 `make all` 直接调用 `cargo build` 构建 RV64 和 LA64 两个内核，
  复制为 `kernel-rv`/`kernel-la`，再由 `submission/patch-elf.py` 修正加载地址。
  它不再经过 `cargo xtask`，避免 xtask 的 2026 依赖和 `-Z json-target-spec`
  等旧工具链不支持的特性。
- 为控制内存和链接时间，release LTO 关闭、codegen-units 设为 16、关闭调试信息。
  根 `Cargo.toml` 的 members 由脚本重写，`rust-toolchain.toml` 固定为镜像预装的
  `nightly-2025-05-20`，并只请求 `rust-src` 组件。

### 2.2 旧工具链兼容（`7b887d99`、`03315a3a`）

所有相对上游源码的旧 Rust 兼容改动集中在
`submission/old_toolchain.patch`，涉及 `core::io`/`BorrowedBuf`、
`cfg_select!`、C variadic、旧 `VaList` API、EFI ABI、`smoltcp` 的 `ip_from`
特性、`Atomic*::try_update` 特性、目标 JSON 的指针宽度字段等。C 变参相关第三方
crate 固定为 `printf-compat 0.2.1`、`lwprintf-rs 0.3.2`，并自带
`kbpf-basic 0.6.0` 的旧 API 补丁。

`submission/Cargo.lock` 是提交树使用的锁定文件，同步时直接复制到根目录；
上游更新依赖后，需要在这里重新生成/校准。具体 API 对照见
[README.md](README.md) 的“2025-05-20 语言/标准库不兼容与处理”一节。

### 2.3 QEMU 直启与 LoongArch 引导（`6e595164`、`49eede5d`）

- `os/StarryOS/kernel/src/entry.rs` 增加比赛启动路径：识别根文件系统中的
  `/glibc/busybox` 或 `/musl/busybox`，启动测试运行器并按顺序执行测试组。
- `submission/patch-elf.py` 把 PIE 内核 ELF 的物理加载地址和入口改为 QEMU
  `-kernel` 需要的地址（RV64 `0x80200000`，LA64 `0x200000`）。
- `platforms/someboot` 的 LoongArch 直启路径兼容 QEMU 构造的最小 EFI 系统表：
  只读取 FDT 配置表，不调用空的 Boot/Runtime Services；关机使用 FDT 的
  `syscon-poweroff` 节点。这部分 QEMU 直启兼容仍只在 `submission`，由
  `branch.patch` 携带。
- 比赛测试运行器仍在 `branch.patch` 中，`patch-elf.py` 仍由分支自有文件保存。

### 2.4 LoongArch PCI 中断映射（`86d9e2ce`）

`drivers/ax-driver/src/pci/fdt/mod.rs` 同时接受旧 QEMU 10.0.2 的 6-cell
`interrupt-map` 布局和新版的 7-cell 布局，避免评测镜像在 PCI 探测时 panic。
该修复已合入 `main`（`10160596`），`branch.patch` 不再包含它。

### 2.5 根文件系统挂载（`9150f6c8`、`e4a5a96b`）

- 评测盘是无分区表的完整 4G ext4 镜像。根挂载前先用只读 ext4 会话比较文件系统
  大小和设备容量，已经占满就跳过自动扩容。
- 扩容后的布局重校验失败时不再中止根挂载，而是尝试挂载扩容前的文件系统。
- 评测镜像每次都是刚复制/解压出来的新文件，宿主机的回写通常在评测容器里无法在
  30 秒块层超时内完成。ext4 挂载收尾的 `fdatasync` 会让 virtio-blk 的 flush
  长期阻塞，曾被误判为设备 I/O 错误。`virtio-blk` 的 host flush barrier 现在
  按 advisory 处理：脏数据仍然写回设备，只是不再等待宿主机的 fsync。NVMe 和
  其他块设备保持原有 flush 语义。
- 根挂载的两项修复已合入 `main`（`85b8f67a`、`112c4f48`），`branch.patch`
  不再包含这些文件。注意 flush barrier 放宽会影响所有 virtio-blk 设备的主机
  持久化语义，它保留在 `main` 是为了让 QEMU 在宿主机回写很慢时仍能启动。

### 2.6 测试运行器（`6e595164` 起，主要见 `339fa063`、`9897a964`、`7b2fef14`、`949817cc`、`9793b343`、`7f853b30`）

`os/StarryOS/kernel/src/entry.rs` 覆盖镜像中全部 12 个测试组（glibc 和 musl
两套，含 `unixbench` 和 LTP）：

- 从镜像里的 busybox 复制初始化程序，避免测试 chmod libc 目录时破坏 init；
- 为当前 libc 切换 `/lib`、`/lib64`、`/usr/lib`、`/usr/lib64` 和
  `LD_LIBRARY_PATH`，补齐 musl loader（含 RISC-V 的 soft-float 变体）；
- 设置 LTP 的 `PATH` 和 `LTPROOT`，修正测试脚本缺少执行位的问题；
- 普通测试组 600s、lmbench 1800s、unixbench 900s；
- LTP 每用例 8s 发 SIGTERM、12s 发 SIGKILL，用例在独立 session 中运行，避免
  辅助程序的 `kill(0, ...)` 误杀测试 runner。平铺、无参数启动的 cgroup 常驻
  辅助程序在 1 秒后接收 USR1 或 TERM，保留实际返回值，父测试内部计时保持原样。
  清理时按 session 限次复查子进程，逆序卸载 `/tmp` 挂载，再释放 loop 设备并
  检查临时目录是否仍有挂载，避免穿过挂载点递归删除。超时后补发组结束标记。
- 每套 libc 的 LTP 分组上限为 1200 秒。每组使用一个 awk 进程精简输出。保留
  RUN、FAIL、Summary 及失败诊断，管道传回原组状态。同步时一并保留文件锁的
  参数校验顺序，避免标准输出接入管道后错误地返回 EBADF。
- `@begin` 和 `@end` 标记每组的客体时间。LTP 每 32 项或单项耗时达到 2 秒时
  输出 `@ltp`，记录序号、结束时刻和包含清理的耗时。
- 运行完毕后执行 `poweroff -f`。

### 2.7 维护与记录（本次整理）

- 根目录新增 `.gitignore`，忽略 `target/`、`kernel-rv`、`kernel-la`、`.cargo/`
  和 Python 缓存。
- `submission/branch.patch` 当前保存 `entry.rs` 中的比赛测试运行器、锁参数校验、共享挂载传播、cgroup v1 和
  someboot 的 QEMU 直启兼容，由同步脚本在 `old_toolchain.patch` 之后应用。
- `submission/eval/` 包含分数提取脚本、历史索引和每次评测的逐测试点报告。
- 同步脚本在解包上游文件时保留可执行位；此前快照中脚本的执行权限是丢失的。

## 3. branch.patch 覆盖的文件

在 PCI、根挂载和 virtio-blk flush 修复 upstream 到 `main` 之后，当前
`branch.patch` 涉及以下 17 个文件，其中 cgroup_v1.rs 为新增文件。

```text
os/StarryOS/kernel/src/entry.rs
os/StarryOS/kernel/src/syscall/fs/lock.rs
platforms/someboot/src/arch/loongarch64/entry.rs
platforms/someboot/src/arch/loongarch64/mod.rs
platforms/someboot/src/efi_stub/loongarch64/mod.rs
platforms/someboot/src/efi_stub/mod.rs
platforms/someboot/src/fdt/mod.rs
fs/axfs-ng-vfs/src/mount/mod.rs
fs/axfs-ng-vfs/src/mount/propagation.rs
fs/axfs-ng-vfs/src/mount/unmount.rs
os/StarryOS/kernel/src/pseudofs/cgroup_v1.rs
os/StarryOS/kernel/src/pseudofs/mod.rs
os/StarryOS/kernel/src/pseudofs/proc.rs
os/StarryOS/kernel/src/pseudofs/proc_mountinfo.rs
os/StarryOS/kernel/src/syscall/fs/mount.rs
os/StarryOS/kernel/src/syscall/task/clone.rs
os/StarryOS/kernel/src/task/thread.rs
```

比赛测试运行器和 QEMU 直启兼容只依赖这份补丁；如果以后新增比赛专属的上游源码
改动，按第 5 节重新生成并更新这里的文件列表。

## 4. 从 main 更新到 submission 的流程

### 4.1 准备与同步

```sh
git switch submission
git status --short          # 应为空；若有改动，先提交或临时保存

# 保险：保留当前分支位置，出问题时可以回退
git tag -f backup/submission-before-sync

git switch main
git fetch origin
git merge --ff-only origin/main
git switch submission

python3 submission/sync_submission.py --source main --commit
```

同步脚本的输出应显示导入的源码树数量；生成的提交信息为
`chore(submission): sync from main <sha>`。如果 `git apply` 报冲突，脚本会停止，
不会把冲突悄悄丢掉：

- `old_toolchain.patch` 冲突：在最新 `main` 上重新适配旧工具链，更新该补丁；
- `branch.patch` 冲突：参考下面第 5 节，在最新 `main` 上解决冲突并重新生成
  `branch.patch`，再重新运行同步。

### 4.2 构建

```sh
make all
```

应生成根目录的 `kernel-rv` 和 `kernel-la`。提交前检查：

```sh
git status --short
git show --stat HEAD
```

### 4.3 启动烟测

使用 QEMU 10.0.2 和评测相同的 1G 内存、单核、无分区表 ext4 测试盘，分别启动
RV64 和 LA64。启动成功的判断标准：

- 日志出现 `virtio-blk: host flush barriers are advisory during this boot`；
- 日志出现 `skipping automatic root growth: ... already fills the device ...`；
- 随后出现 `#### OS COMP TEST GROUP START ... ####`，并正常进入各测试组；
- 不再出现 `failed to prepare disk root: Io` 或之前任何根挂载 panic；
- 最终执行 `poweroff -f`，QEMU 正常退出。

本地当前验证环境的参考路径：QEMU 10.0.2 位于
`/opt/qemu-bin-10.0.2/bin`，测试镜像为 `~/testdata/sdcard-rv.img` 和
`~/testdata/sdcard-la.img`；服务器上源码目录是
`/home/wzy/VenuOS-submission`。这些路径只用于本地烟测，不属于提交内容。

### 4.4 提交与记录

```sh
git push eduxiji submission:main
```

平台评测完成后，把新的结果页提取到记录目录：

```sh
python3 submission/eval/collect_scores.py '/path/to/评测结果.txt' \
    --revision "$(git rev-parse --short HEAD)" --record submission/eval
git add submission/eval
git commit -m "docs(submission): record evaluation result"
```

完整评测通常需要约 2 小时，平台 QEMU timeout 为 7200 秒；没有 panic 时不要提前
中断。分数索引和逐测试点报告会写入 `eval/history.md`、`eval/history.csv` 和
`eval/runs/`。

## 5. 重新生成 branch.patch

如果在 `submission` 上改了 `main` 的普通源码并希望保留，先提交这些改动，再按下面
步骤生成 `branch.patch`。思路是：在临时 worktree 中构造“最新 main + 旧工具链
补丁”的基线。挂载与 cgroup 相关的上游文件只重放补丁中的改动。两分支的
proc、clone 和 v2 控制器接口有差异。当前补丁按 main 的可用控制器生成表格，
main 暂无 v2 的 controller_count，未挂载 v1 时按根组计数。若修改这些上游文件，
请在下面 git apply 之后、生成差异之前补上增量并核对依赖。

```sh
repo=$(git rev-parse --show-toplevel)
tmp=$(mktemp -d)
git worktree add --detach "$tmp" main

(
    cd "$tmp"
    git apply --whitespace=nowarn "$repo/submission/old_toolchain.patch"
    git add -A
    git -c user.name=submission-sync -c user.email=sync@localhost \
        commit -qm 'temporary sync base'

    paths=(
        os/StarryOS/kernel/src/entry.rs
        os/StarryOS/kernel/src/syscall/fs/lock.rs
        platforms/someboot/src/arch/loongarch64/entry.rs
        platforms/someboot/src/arch/loongarch64/mod.rs
        platforms/someboot/src/efi_stub/loongarch64/mod.rs
        platforms/someboot/src/efi_stub/mod.rs
        platforms/someboot/src/fdt/mod.rs
    )
    for p in "${paths[@]}"; do
        mkdir -p "$(dirname "$p")"
        git -C "$repo" show "HEAD:$p" > "$p"
    done
    k=os/StarryOS/kernel/src
    git apply --include='fs/axfs-ng-vfs/src/mount/*' --include="$k/pseudofs/*" \
        --include="$k/syscall/fs/mount.rs" --include="$k/syscall/task/clone.rs" \
        --include="$k/task/thread.rs" "$repo/submission/branch.patch" || exit 1
    git -C "$repo" show "HEAD:$k/pseudofs/cgroup_v1.rs" > "$k/pseudofs/cgroup_v1.rs"
    git add -N "$k/pseudofs/cgroup_v1.rs"
    git diff --binary > "$repo/submission/branch.patch"
)

git worktree remove --force "$tmp"
```

生成后检查 `git diff -- submission/branch.patch`，然后在干净的工作树上重新运行
同步脚本验证补丁可应用。若第 4.1 节的同步因 `main` 更新而冲突，也可以先在临时
worktree 中应用旧补丁后用 `git apply --3way branch.patch` 手工解决，再把解决后的
文件写回对应路径，按上面的方法重新生成补丁。

## 6. 维护清单

- [ ] 普通源码改动已经 upstream 到 `main`，或者已写入 `branch.patch`
- [ ] `old_toolchain.patch` 在最新 `main` 上可应用
- [ ] `sync_submission.py --source main --commit` 成功
- [ ] `make all` 两个内核构建成功
- [ ] RV64/LA64 QEMU 烟测通过
- [ ] 平台评测结果已用 `collect_scores.py --record` 记录
- [ ] 提交前确认 `target/`、`kernel-rv`、`kernel-la`、`.cargo/` 没有被 `git add`
