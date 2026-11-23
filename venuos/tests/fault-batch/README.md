# 批量只读缺页生命周期测试

## 1. 测试边界

本用例从真实 Linux ABI 检查文件映射生命周期，补充内核 `optional_read_batch_cancellation_preserves_other_publishers` 的确定性回滚证明。测试文件放在竞赛资产目录，通过任务工具的 external QEMU 入口运行；不修改公共系统测试清单。

### 1.1 可观察行为

`main.c` 将文件映射到八页对齐窗口，检查完整页、部分 EOF 页的零尾、`mincore` 驻留、`mprotect` 权限转换、`clone`/`clone3` 的 COW 隔离、`madvise(MADV_DONTNEED)` 后重新读取文件、固定地址 `mremap`、`truncate`/`ftruncate` 后的 SIGBUS 与重新增长、`execve`/`execveat`、两种退出入口及解除映射。涉及本次 MM 路径的入口使用直接 `syscall()`。子进程的内容和退出状态均由父进程核对，失败输出 `FAULT_BATCH_FAILED` 并非零退出，全部完成才输出 `FAULT_BATCH_PASSED`。

共享缓存索引候选复用同一文件生命周期，在映射前直接调用 `fsync` 和 `fdatasync`，
随后核对 `pread64` 的整页内容，以及 `read`、`readv`、`preadv`、`preadv2(flags=0)` 的跨页字节。
相邻页使用不同内容，错误偏移或遗漏第二页复制会使相同判定失败；这部分补充缓存命中读取与
写回后的内容证明，不扩展为各入口所有 flags、权限或错误优先级的兼容保证。

页长度取自 `sysconf(_SC_PAGESIZE)`，窗口、文件偏移和 `mincore` 位图按实际基页计算。
StarryOS 的 4 KiB 与 Linux LA64 的 16 KiB 都使用同一判定，不能把四个 4 KiB 偏移
误当作 Linux LA64 的四个独立驻留位；部分 EOF、跨页复制与截断后 SIGBUS 的检查保持不变。

### 1.2 环境与限制

`run.py` 静态交叉编译程序，复制 `~/sdcard-{la,rv}-pub.img` 为逐次独立文件，先运行 `e2fsck` 完成原镜像待恢复的日志，再使用 `debugfs` 注入并回读校验。随后调用 `cargo xtask starry test qemu --build-config ... --qemu-config ... --rootfs ...`，由任务工具构建批量候选并采用写入丢弃策略启动。客户机使用 LA64 12 核或 RV64 8 核、8 GiB；该运行是功能验证，不能用于性能结论。

## 2. 执行与判定

所有命令从仓库根目录执行，输出目录必须尚不存在，以免混淆不同源码和镜像的证据。

### 2.1 目标系统

先载入交叉工具链，再选择目标。`run.py` 将使用对应的 `build-<arch>-qemu-fault-around-batch.toml`，QEMU 的唯一成功判定匹配程序末尾的完整成功行。

```bash
. venuos/env.sh
python3 venuos/tests/fault-batch/run.py --arch la64 --output /tmp/fault-batch-la64
python3 venuos/tests/fault-batch/run.py --arch rv64 --output /tmp/fault-batch-rv64
```

测试串行执行，保留外层命令日志、`inject.log`、生成的 QEMU 配置和客户机输出。程序未完成时不得以启动成功代替测试通过。

### 2.2 Linux 对照

同一 C 程序可在 Linux 宿主运行，验证用例本身的预期。容器若过滤 `clone3`，仅宿主允许显式传入 `--host-no-clone3`，并记录 `HOST_CLONE3_FILTERED`；目标运行不传此参数，`clone3` 失败仍必须导致整项失败。

```bash
gcc -std=c11 -O2 -Wall -Wextra -Werror venuos/tests/fault-batch/main.c -o /tmp/fault-batch-host
/tmp/fault-batch-host --host-no-clone3
```

对照只证明用例覆盖的映射行为，不能扩展成各系统调用所有参数、权限、错误优先级或并发组合均兼容的结论。
