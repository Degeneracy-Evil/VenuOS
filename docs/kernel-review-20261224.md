# VenuOS 内核排查与修复计划 · 2026-12-24

基于 submission-icount 的 c024ef58。下文内核相对路径以 os/StarryOS/kernel/src 为起点。证据来自静态代码、~/eval/official-results/20261224-1717-c024ef58-1502.html 对应的 runs/official-c024-extracted 和 ~/eval/ltp-perf-20261223 的历史实验。本轮未重新编译或运行 QEMU。历史实验没有统一到当前 shift=1 和构建配置，适合定位方向，不能换算本轮分数。

## 1. 先恢复观测能力

- LA 串口在 lmbench-musl 中明确提示超过 1 MiB 截断。提取日志中含 synchronous SIGSEGV 的行占 857647 字节，3444 行中 3351 行是 0x1000，91 行是 0x2000。glibc 在相似输出后完成 Protection fault 测量。task/user.rs:56 在交付信号前逐次 warn，包括用户程序主动触发并捕获的异常。这足以解释大量日志消耗，尚不能证明所有故障都是预期的。LA 缺少 basic-musl 判分详情，不能据此认定系统调用回归，也不能用后段截断直接解释前段漏判。
- RV 串口约 698 KB，有 259 个 RUN LTP CASE，最后 cve-2016-7117 没有结束标记。单凭末行无法区分外部超时、测试自身耗时和内核停滞。单跑、按相同前缀重放，保存宿主退出码、超时原因、最后一次 guest uptime 和任务状态，再判断。两架构现象分开处理。
- 当前官方 lmbench 的 fork+exit / fork+execve / fork+shell，单位 ms，RV glibc 为 6.51 / 5.64 / 59.31，RV musl 为 4.62 / 5.06 / 57.64，LA glibc 为 8.34 / 8.38 / 93.28。各项是独立工作负载，不能相减得到 exec 自耗时。

## 2. LTP 的两种时间损失

**清理失败会反复重试。** full1200-musl.log 中对 cgroup.subtree_control 写 -pids 返回 EINVAL。full → cgfix → cgkill 三份 1200-cases.csv（文件名前缀直接拼接）显示以下变化，单位为 guest 秒，括号内是退出码。

| musl 用例 | full | cgfix | cgkill |
|---|---:|---:|---:|
| cgroup_core01 |13.34 (143)|0.91 (32)|0.90 (32)|
| cgroup_core02 |13.35 (143)|0.87 (32)|0.86 (32)|
| cgroup_core03 |13.33 (143)|0.94 (32)|1.04 (0)|
| clone303 |13.32 (143)|0.98 (0)|1.06 (0)|

45cd554c 已修复禁用 pids，2ed9cd9c 已实现 cgroup.kill。四例共省约 49 秒。官方 RV core03 有两条 TPASS，core01/02 明确因 memory 不可用 TCONF。ltp_testcode_perf.sh 即使返回 0 也打印 FAIL LTP CASE，应解析返回码和 Summary。cgroup_fj_function.sh、stress.sh 缺少位置参数，不能按控制器失败处理。cgkill 的 float 系列、dns-stress.sh、epoll-ltp 仍各约 15 秒，需逐项检查退出原因。

**大量短用例仍然慢。** 按 libc 和 case 连接 cgkill1200-cases.csv 与 linux1200-cases.csv，保留两侧 rc=0 且 tpass 字段相同的行，按 duration 统计。musl 184 例合计 216.0 对 34.7 秒，中位 0.93 对 0.07 秒。glibc 184 例合计 230.0 对 32.3 秒，中位 0.99 对 0.07 秒。只覆盖共同完成的子集，不能外推全量。计时从脚本执行单个文件前到返回后，包含测试框架、子进程和输出。要在同一脚本下逐层对比空程序、动态程序、空 LTP 框架、accept01，记录每例 clone/exec/fault 次数，才能量化启动开销的贡献。

## 3. 进程与内存的关键路径

forkprobe-prof5.log 的 hist 第一累计时间列换算为秒，覆盖混合探针。父子阶段嵌套，跨任务有重叠，不能相加。埋点本身有成本。

| 路径 | 证据与判断 | 下一步 |
|---|---|---|
| fork | sys_clone 6.122，clone_aspace 2.968，VMA 循环 2.234，其中发布 PTE owner 1.057、clone_map 0.721。clone_task 1.592，publish_activate 1.059。clone_publish_cgroup 仅 0.0088，未覆盖所有记账 | mm/aspace/mod.rs:7636 起逐 VMA 构建新根，publish_prepared_pte_owners 每批建两个 Vec 并逐 owner 准备 slot。独立改变 VMA 数和驻留页数，测分配、rmap、父 PTE 降权和 TLB 刷新。先试复用暂存区和批量建根，再评估只读可重建文件映射延迟安装。单独测 activate 是否包含调度切换 |
| exec | sys_execve 1.667，exec_load_app 1.355，ELF 0.690，stack 0.655 | mm/loader.rs:1006–1039 仅预填栈数据覆盖页，stack 计时还包括堆映射。拆分参数打包、populate、写入、堆映射及旧地址空间释放，确认是否重复遍历后再合并 |
| 缺页 | fault_handled 6.013，fault_around_prepare 2.215，其中 leaf 1.338，apply 0.920。mm_apply_hold 2.145，mm_apply_wait 0.019 | mm/aspace/lifecycle/fault_around/batch.rs:201 逐邻页 prepare_pinned_fault 和 reserve_slot。先测关预映射、小窗口、默认窗口的总时间和后续缺页数。记录准备、成功、取消、实际访问页数。优先减少无效工作，当前锁等待数据不足以支持先换锁 |
| wait | sys_wait4 27.916 跨越 block_on_user，包含子进程运行。prof6 的 fork_wait_split 批量创建 50 个子进程，平均创建 19.08 ms，随后等待 0.60 ms | syscall/task/wait.rs:427–523、571 起均有预扫描及循环内再次收集。分别计时扫描、阻塞、唤醒到运行、回收。测单 PID、任意子进程、1/50/500 子进程。若扫描显著，合并第一次检查，保留注册事件后的复查与每次唤醒重扫 |

forkprobe-prof6-vfork.log 中 fork_exit 17.90 ms，libc vfork_exit 17.02 ms，显式 CLONE_VM | CLONE_VFORK 为 7.74 ms。probe-fork-vfork.c:226 提示旧 libc 可能走普通 fork。先记录实际 flags，不能据函数名认定共享地址空间失效，也不能把普通 fork 改成共享 VM。验证 COW 写隔离、DONTFORK/WIPEONFORK、memfd、swap、失败回滚与退出后引用归零。wait 同时回归 WNOHANG、WNOWAIT、ptrace、并发回收及 rusage。

## 4. cgroup 与 namespace 的结构性缺口

1. components/ax-cgroup/src/node.rs:63–139 的控制器解析与开关仅支持 pids，pseudofs/cgroup.rs 也只有基础文件和 pids 系列。新增 memory 要先定义页的记账归属、祖先传播与释放点，覆盖匿名页、COW、共享文件缓存、迁移、回滚和最后引用释放。先实现可核对的 current 和统计，再接限制、事件及回收。按 core01/02 的实际断言验收，避免仅声明可用。task/user.rs 中 NoMemory 返回无信号，需验证持续拒绝分配时是否无限重试，再启用硬限额。
2. node.rs:236 逐节点取成员快照，cgroup/mod.rs:137 再逐个发信号。与 membership.rs 的预留、发布、迁移之间存在待验证的并发窗口。父组禁用与子组启用也分开检查和写入。用同步屏障构造交错，检查遗漏、重复计费和层级不变量。若复现，统一树变更的同步或代际校验，锁外发信号。全局 membership 锁和 ancestry 分配先测深度、并发度及持锁时间。
3. syscall/task/namespace.rs:30、130 起显示 NsProxy 按进程发布，may_join 限初始 user ns，unshare 的特权检查仅覆盖 NEWNS 和 NEWCGROUP。namespace/user.rs 用映射标志表达配置状态。先建立 clone/unshare/setns 共用的权限与组合校验，明确调用线程、共享 FS、目标所属 user ns 和 PID 子代视图。覆盖 nsfd/pidfd、兄弟线程可见性、失败后所有视图不变，再逐步拆分线程持有的命名空间引用。
4. namespace/ipc.rs 和 net.rs 主要分配 ID。ipc/mqueue.rs:1263 的 MQ_REGISTRY 按名称全局索引，syscall/ipc/mqueue.rs 直接查表。先把队列名、计数和对应 tunable 绑定到 IPC ns，测跨 ns 同名创建、unlink、旧 fd 存活及最后引用清理。file/net.rs:272 已按根空间过滤接口，官方 clone09 在读取 /proc/sys/net/ipv4/conf/lo/tag 时 ENOENT。补齐按 netns 保存的实际状态，交叉验证 proc、netlink、接口与端口可见性。另测 cgroup namespace 相对路径、挂载根和 PID 可见性，不能从 ns ID 差异推断隔离成立。

## 5. 建议提交顺序与验收

1. **P0 评测与日志**。保留首次异常和未处理致命信号详情，对重复可恢复故障采样并累计，诊断构建允许全量。用 ~/eval/harness/run_eval_icount.py 固定 shift=1、镜像哈希、内核配置与 QEMU 参数，双架构分别短跑再并跑。验收 lmbench 两套 libc 有结束标记、信号行为不变、记录完整串口与模拟 1 MiB 截断后的分数差。
2. **P1 性能基线与单变量优化**。先复跑 forkprobe 和 LTP 共同子集，每组至少三次，报告中位数、波动、预算内完成数和 TPASS。按 fork 批处理、fault-around 窗口、exec、wait 顺序独立提交。无埋点构建确认收益超出运行波动，若缺页转移导致端到端变慢则撤回该优化。
3. **P1 正确性回归**。与性能实验分支分开，先固化四个 cgroup 清理用例及并发测试、namespace 权限矩阵、clone09 和 IPC 同名测试。先修权限和资源归属，再扩接口。要求清理无重复 TBROK，失败不会改变原空间或遗留任务计费。
4. **P2 内存控制器与全量验证**。等页生命周期计数稳定后接入 memory，检查压力下可前进、释放后计数恢复、无额外重复记账。最后双架构、双 libc 重跑完整预算，按通过、失败、跳过、超时、未启动分别报告，并保留首个未完成用例与上下文。
