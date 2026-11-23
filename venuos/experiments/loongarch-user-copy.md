# LoongArch 用户复制机器字优化

## 1. 复制与恢复

本轮优化 [`user_copy.S`](../../components/axcpu/src/arch/loongarch64/user_copy.S) 的普通内存复制，
对应 [DEVELOPMENT §4.27](../DEVELOPMENT.md)。函数仍返回未复制字节数，成功返回零；调用方、参数和异常表格式不变。

### 1.1 对齐路径

请求至少包含 8 字节，且源、目的地址模 8 相同时，先逐字节复制前缀，使两端共同对齐，
再用一对 `ld.d`、`st.d` 复制每个完整机器字。主体只在剩余长度至少为 8 时执行，尾部继续逐字节复制。
两端模 8 不同时沿用字节循环及原来的 `bgtz` 退出条件，不依赖硬件非对齐访问或 SIMD。

每个完成的加载、存储对之后才更新两个指针和 `$a2`。因此，在任一可故障的指令处，
`$a2` 都等于请求长度减去已成功写入的前缀长度。实现不预读下一机器字，也不在请求范围之外访问。
对齐的 8 字节访问不会跨越本项目的页边界，页级权限故障不会在该机器字内部留下另一个可复制的页内前缀。

### 1.2 异常顺序

前缀、主体和尾部的六条加载、存储指令都登记在普通 `__ex_table`，恢复目标仍返回当前 `$a2`。
[`handle_page_fault()`](../../components/axcpu/src/arch/loongarch64/trap.rs)
先交给操作系统缺页处理器，成功时重试原指令，未解决时才使用普通异常表。
本轮没有把这些访问移入会绕过补页处理的 `__nofault_ex_table`。

主体中的加载故障尚未写入目的地址；存储故障也尚未推进进度。
若 COW 或延迟分配解决故障，保存的寄存器和指令地址继续原复制；否则返回整个当前机器字及其后缀的剩余长度。
这种逐对提交进度的方式不需要为多字展开额外维护故障偏移，也不改变上层用户内存错误转换。
Linux v6.12 的 [LoongArch 复制实现](https://github.com/torvalds/linux/blob/v6.12/arch/loongarch/lib/copy_user.S)
提供未复制长度和异常修复的参照；本实现没有引入其依赖 `CPU_FEATURE_UAL` 的非对齐快速路径。

## 2. 验证证据

构建和运行使用项目任务入口。原始数据、冻结产物、源码差异、输入哈希、完整命令和反汇编位于
[`venuos/logs/user-copy-20261123`](../logs/user-copy-20261123/)，该目录为本地实验产物，不纳入源码提交。

### 2.1 复制契约

[`user_copy_preserves_ranges_and_fault_progress()`](../../os/StarryOS/kernel/src/mm/access.rs)
直接调用真实汇编，覆盖零长度、全部 8×8 对齐组合、机器字边界附近和跨页长度、内容及范围外哨兵。
测试另分配三个真实内核虚拟页，撤销中间页映射，分别触发源、目的端故障，核对可访问前缀、
精确的 17 字节未复制长度和保护页之后的哨兵。只读目的页验证存储失败不提交进度。

该用例是单进程内的复制契约与体系结构异常集成测试，在真实 LoongArch QEMU 中执行。
如果在可故障访问前减去机器字长度，保护页用例的返回长度会错误减少 8；
遗漏机器字异常表记录则会发生内核异常，而非通过测试。这个缺陷敏感度说明来自代码与断言分析，未声称额外执行了变异版本。
测试不依靠源码匹配，也没有绕过生产模块引入另一份复制实现。

旧实现和带临时计时入口的候选均通过 254 项内核测试，入口为
`cargo xtask ktest qemu -p starry-kernel --arch loongarch64 --profile release --config venuos/configs/build-loongarch64-qemu.toml`。
其中一项是临时计时入口；正式源码已移除该入口，仅保留复制契约测试。
移除计时入口后重新构建并执行最终源码，253 项内核测试全部通过，日志为 `final-ktest.log`。
`cargo xtask clippy --package ax-cpu --package starry-kernel --jobs 4` 展开的 128 个检查全部通过，
没有失败或跳过；`cargo fmt`、定向 Rustfmt 检查、差异和链接检查、接缝检查均通过。

`check_exception_records.py` 读取冻结 ELF 的加载段和异常表，确认原实现有两条记录，候选有六条记录，
全部指向函数的剩余长度返回出口。`exception-records.json` 保存相对指令偏移；
`candidate-user_copy.asm.txt` 确认实际生成 `ld.d`、`st.d`，且 `$a2` 的扣减位于存储之后。
这种静态核对补充链接证据，不能代替前述真实故障测试。

### 2.2 系统调用路径

增强既有 [`mm-transition-safety`](../../test-suit/starryos/qemu/system/mm-transition-safety/src/main.c)
中的管道 COW 阶段：数据量从 10 字节扩为 513 字节，直接使用 `SYS_read`、`SYS_write`，
并把父进程内容不变的判定从首字节扩大到整页。既有共享 MM 权限变更、延迟映射及丢弃后重新缺页阶段继续保留。

对照和候选都通过 `cargo xtask starry test qemu --arch loongarch64 -c qemu/system/mm-transition-safety`，
日志具有该程序的独立开始、通过标记及最外层成功结果。宿主 Linux 也通过增强用例；
宿主无法写入 `/root`，所以仅在临时副本中把临时文件前缀改为 `/tmp`，未改变复制输入、断言或错误处理。

本次直接核实的系统调用路径如下。结论限定为本轮复制、COW 和权限相关场景，不宣称完成所有系统调用及其全部参数的兼容性审计。

| 系统调用/编号 | Linux 基准与稳定链接 | Linux 可观察语义 | StarryOS 入口与调用链 | 实现结论 | 测试与证据 |
| --- | --- | --- | --- | --- | --- |
| read / LA64 63，COW 与权限路径 | [Linux v6.12 read_write.c](https://github.com/torvalds/linux/blob/v6.12/fs/read_write.c)、[copy_user.S](https://github.com/torvalds/linux/blob/v6.12/arch/loongarch/lib/copy_user.S) | 内核写入私有用户页可解决 COW；只读目标拒绝复制，不修改父进程页面 | `sys_read` → 进程 fd 表中的 `Pipe::read` → `VmBytesMut` → `UserMemoryProvider::write` → `copy_to_user` → 进程 MM 缺页处理及 `user_copy` | 正确 | 513 字节直接系统调用、父进程整页隔离及既有权限变更阶段；Linux、对照与候选通过 |
| write / LA64 64，管道输入路径 | [Linux v6.12 read_write.c](https://github.com/torvalds/linux/blob/v6.12/fs/read_write.c)、[copy_user.S](https://github.com/torvalds/linux/blob/v6.12/arch/loongarch/lib/copy_user.S) | 用户输入复制进管道，返回成功传输长度，接收端得到相同内容 | `sys_write` → 进程 fd 表中的 `Pipe::write` → `VmBytes` → `UserMemoryProvider::read` → `copy_from_user` → `user_copy` | 正确 | 直接 `SYS_write` 检查 513 字节返回值，子进程比较完整内容；Linux、对照与候选通过 |

原语同时服务其他用户内存消费者，本轮不改变它们的调用顺序、参数校验和错误码转换。
底层保护页测试核实剩余长度，系统用例补充真实进程 MM、COW 和权限路径，二者负责不同风险。

### 2.3 局部性能

对同一 `ktest` 产物使用仓库已有 [`run-qemu.sh`](../scripts/run-qemu.sh) 补充官方环境测量：
官方 QEMU 10.0.2、官方 LA64 镜像快照，固定 `-smp 12 -m 8G`。每个版本独立启动三次，
每次对每组参数测量三次并取中位数，再取三次启动的中位数。计时区间之外检查内容和返回值，未启用 profiling。
每个样本复制总计 8 MiB；下面的时间按调用次数折算。

| 长度与源/目的偏移 | 对照 ns/次 | 候选 ns/次 | 加速比 |
| --- | ---: | ---: | ---: |
| 32 字节，0/0 | 88.0 | 33.8 | 2.61 |
| 256 字节，0/0 | 619.9 | 92.7 | 6.69 |
| 4096 字节，0/0 | 8682.6 | 1241.8 | 6.99 |
| 65536 字节，0/0 | 138838.6 | 19743.7 | 7.03 |
| 4096 字节，3/3 | 8724.7 | 1288.7 | 6.77 |
| 4096 字节，0/1 | 8572.8 | 9096.4 | 0.94 |

全部 12 组参数、每次启动的中位数及原始样本保存在 `summary.json`、`samples.json`。
不等对齐余数仍走字节路径，这组样本的候选耗时变化约为 -3.7% 至 +6.1%，没有一致加速。
未固定宿主 NUMA 或 vCPU 亲和性，局部 QEMU 结果不能代表真实硬件带宽，也不能换算为 BuildStorm 整体收益。
本轮没有运行完整 BuildStorm 编译计时。
