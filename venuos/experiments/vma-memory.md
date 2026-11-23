# VMA 查询与内核内存填充优化

## 1. 实现范围

本轮只修改 StarryOS 的单地址 VMA 查询和实际导出的内核 `memset`，对应接缝为
[DEVELOPMENT §4.26](../DEVELOPMENT.md)。两处都保留原有接口与可观察结果。

### 1.1 不可变树查询

[`VmaMap::lookup_entry()`](../../os/StarryOS/kernel/src/mm/aspace/vma.rs)
原先在下降过程中克隆节点和候选 entry 的 `Arc`，它们增加引用计数，并不复制节点。
现在通过 `as_deref()` 借用不可变节点，命中半开区间即返回，只克隆最终返回的 entry。
`&self` 保证遍历期间树仍然存活；返回的 `Arc<VmaEntry>` 继续独立持有映射操作及元数据。
插入、删除和旧快照的路径复制协议保持不变。

### 1.2 对齐填充

[`kmod::kprint::memset()`](../../os/StarryOS/kernel/src/kmod/kprint.rs)
是当前双架构 ELF 中实际解析的强符号，编译器生成的普通内存填充也会使用它。
原实现按字节写入；现在先写不超过一个机器字的对齐前缀，再以 `usize` 写入主体，最后处理字节尾部。
只有剩余长度足够时才写入完整机器字，不要求调用方增加对齐，也不在范围外访问内存。
零长度不访问指针，填充值继续截断为 `u8`，返回原目的地址。

这里不用 `ptr::write_bytes()` 替代实现体，因为该符号本身承担 `memset` 的实现责任，
必须排除编译器再次生成对 `memset` 的调用。当前 RV64 和 LA64 反汇编均包含主体的 64 位存储，
没有函数调用；实现不依赖 SIMD、非对齐机器字或额外 CPU 扩展。

### 1.3 其余复制路径

逐字节代码需要结合最终符号和访问契约判断。下表记录本轮检查结果，未把不同地址域的复制统一替换。

| 路径 | 检查结果 |
| --- | --- |
| StarryOS ELF 的 `memcpy` | 转入 `compiler_builtins::mem::memcpy`；RV64 反汇编已有机器字复制及非对齐源的移位拼接。未覆盖该实现。 |
| [`ax-std` libc 兼容层](../../os/arceos/ulib/axstd/src/os/libc_compat.rs) | `memcpy` 已在两地址对齐余数相同时按机器字复制，其他情况逐字节；`memset`、`memmove` 仍有逐字节实现。本轮 StarryOS 产物没有采用这里的 `memcpy` 强符号。 |
| [`axlibc` C 字符串函数](../../os/arceos/ulib/axlibc/c/string.c) | 存在逐字节后备实现，属于另一条 libc 构建路径，本轮未修改。 |
| [`drm-kapi` 复制接口](../../components/drm-kapi/src/primitives.rs) | 普通 `memcpy` 使用 `ptr::copy_nonoverlapping`；`memcpy_fromio` 每字节执行易失读取，不能直接换成普通内存复制。 |
| [`LA64 user_copy`](../../components/axcpu/src/arch/loongarch64/user_copy.S) | 该轮产物仍逐字节复制；后续同对齐余数的机器字优化及故障语义验证见 [LoongArch 用户复制机器字优化](loongarch-user-copy.md)。 |
| [`RV64 user_copy`](../../components/axcpu/src/arch/riscv64/user_copy.S) | 已有展开的机器字复制、非对齐源的移位拼接以及字节尾部；不能把尾部代码误判为整个复制都逐字节。 |

客户机复制和 `kernel_copy.S` 中的 nofault 复制也存在逐字节路径，它们额外维护地址域或故障恢复契约。
这些是后续单独测量和设计的候选，本轮没有改变用户内存、客户机内存或 MMIO 的访问边界。

## 2. 验证证据

验证把语义检查、代码生成和局部耗时分开记录。原始产物、源码差异、输入哈希、命令和日志保存在
[`venuos/logs/vma-memory-20261123`](../logs/vma-memory-20261123/)。该目录为本地实验产物，不纳入源码提交。

### 2.1 正确性与代码生成

VMA 查询增强已有 `snapshots_are_not_mutated_by_path_copy`，覆盖旧根隔离、命中、空洞、区间两端和最大地址。
新增 `memset_preserves_bytes_outside_the_requested_range`，通过真实 C 函数指针检查零长度、全部机器字对齐余数、
机器字边界附近及 4 KiB 长度、填充值截断、返回指针和范围外哨兵。哨兵与写入值不同，遗漏写入或越界写入都会失败。
两者属于进程内算法测试，通过真实 QEMU 内核测试入口执行；本次保持行为不变，对照与候选都应通过相同断言。

临时计时版本使用 `cargo xtask ktest qemu -p starry-kernel --arch <arch> --profile release --config <对应竞赛配置>`
构建和执行，两版本 RV64 均为 251 项通过，LA64 均为 254 项通过，失败数为零。
其中两项是临时计时入口，已从正式源码移除；正式代码保留正确性测试。
`measurement.patch` 保存可重新应用的临时计时代码，`production.patch` 与各冻结产物的 `source.patch` 保存源码依据。

移除计时入口后重新运行相同的 `ktest` 命令：RV64 为 249 项通过，LA64 为 252 项通过，均为零失败，
日志分别为 `final-rv64.log` 和 `final-la64.log`。`cargo fmt`、两个源文件的定向 Rustfmt 检查、
`git diff --check`、文档链接检查和 `venuos/scripts/check-seams.sh` 均通过。
`cargo xtask clippy --package starry-kernel --jobs 4` 展开的 88 个目标与功能组合全部通过，
日志为 `clippy.log`；工具对既有 Rust #134375 的处理沿用仓库规则，本轮没有新增 `allow`。

RV64 的 `memset` 主体出现 `sd`，LA64 出现 `st.d`，两者均无函数调用。
反汇编见 `candidate-{rv64,la64}-memset.asm.txt`；这只证明所测目标与固定工具链的代码生成，不代替其他目标的运行证据。

### 2.2 局部性能

`ktest` 默认会替换为受管理的根镜像，且没有显式官方镜像的运行参数。因此使用仓库已有
[`run-qemu.sh`](../scripts/run-qemu.sh) 对同一 `ktest` 产物补测：官方 QEMU 10.0.2、官方镜像快照、
RV64 固定 `-smp 8 -m 8G`，LA64 固定 `-smp 12 -m 8G`。每个版本每架构独立启动三次；
每次启动内每项测量再取三个样本的中位数，最后取三次启动的中位数。
计时没有启用 profiling；没有固定宿主 NUMA 或 vCPU 亲和性，因此这里只判断局部变化方向。

查询测量使用 16、128、1024 个 VMA，每项执行 65,536 次确定性地址查询，命中和空洞各半。
填充测量使用 32、256、4096 字节以及偏移 0、1，每项执行 8,192 次，定时区间之外检查结果。
下面列出较大规模的结果；完整样本、每次启动的中位数和全部规模见 `samples.json`、`summary.json`。

| 架构与操作 | 对照 ns/次 | 候选 ns/次 | 加速比 |
| --- | ---: | ---: | ---: |
| RV64，1024 VMA 查询 | 556.7 | 238.4 | 2.33 |
| LA64，1024 VMA 查询 | 526.1 | 228.7 | 2.30 |
| RV64，4096 字节填充，偏移 0 | 4911.5 | 904.0 | 5.43 |
| LA64，4096 字节填充，偏移 0 | 4369.2 | 545.0 | 8.02 |
| RV64，4096 字节填充，偏移 1 | 5062.3 | 914.7 | 5.53 |
| LA64，4096 字节填充，偏移 1 | 4375.6 | 527.1 | 8.30 |

这些数值来自 QEMU 中的局部循环，不是实际硬件内存带宽，也不是 BuildStorm 整体收益。
小尺寸填充和较少 VMA 的完整结果也有改善，但不能据此推断所有调用长度、地址分布或并发负载都同比加速。
本轮未运行完整 BuildStorm 编译计时，未把局部加速比换算成整轮耗时变化。
