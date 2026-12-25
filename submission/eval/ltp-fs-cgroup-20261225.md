# fs_bind 与 cgroup v1 回归

本轮对比[上一轮本地基线](ltp-p0-20261225.md) `8f3d4702` 与本轮 `1723c29d`。QEMU 10.0.2，单核、1 GiB、icount shift=1，按原分批方式逐例计时。客体秒数包含运行器的包装和清理，不包含开机、跨组开销和额外的 access01。两个版本分别保存实际输入、串口和逐例结果。没有发起官方评测。

## 标准平铺执行

| 架构和 libc | fs_bind 96 项用时 | cgroup 18 项用时 |
|---|---:|---:|
| RV glibc | 73.77 → 73.89 | 26.52 → 27.79 |
| RV musl | 65.67 → 65.98 | 26.65 → 26.74 |
| LA glibc | 96.38 → 96.45 | 28.13 → 28.22 |
| LA musl | 88.78 → 89.24 | 28.33 → 28.41 |

相对上一轮，本轮 fs_bind 增加 0.07 至 0.46 个客体秒。cgroup 增加 0.08 至 1.27 秒，最大差异来自 RV glibc，其中 8 个工作进程合计增加 0.91 秒。只做单轮对照，信号交付和清理耗时有波动，尚无稳定提速证据。

### 共享挂载

`eaf10282` 保留共享兼从属挂载的上游关系，向下游逐层复制移动的挂载树，保留子挂载的传播方向。目标路径在修改原树之前解析，避免向同一操作产生的新副本继续传播。共享父挂载下的源和移入共享点的不可绑定子树会被拒绝。卸载时保留下游私有子树，原组仍检查使用中引用和其他子挂载。mountinfo 可同时显示 shared 和 master。

每种组合中 fs_bind 退出 0 的条目由 78 增至 96，Summary 的 passed 合计由 2489 增至 2583。新增的 18 项分为普通绑定 6 项、cloneNS 2 项、move 7 项、rbind 3 项。cloneNS06 和 cloneNS07 分别多通过 19、13 项。四种组合中另测的 32 项挂载和命名空间用例，逐项退出码及通过数均与基线一致。宿主 VFS 串行、六线程和同步补丁重放各通过 59 个单元测试及 10 个集成测试。

### cgroup

`1723c29d` 增加独立于 v2 的 v1 层级、同一父目录内重命名、tasks 和 cgroup.procs 迁移、notify_on_release 标志继承、扩展属性及 procfs 展示。pids 限额在复制地址空间之前逐级预留，失败自动撤回。线程开始退出时先释放计数，避免 pthread_join 被唤醒后仍读到旧值。未挂载 v1 时 fork 和 exit 跳过 v1 成员锁。

- 原始列表每套 libc 的标准 Summary 仍为 4。cgroup_xattr 从 32 变成 0，旧式输出没有标准 Summary。单独保留完整输出时每套均有 143 条 TPASS，不能据此推断官方加分。重复挂载相同控制器时，原有层级和成员共享，各挂载分别控制 xattr 可用性。保留原挂载时每种组合连续运行 4 次均退出 0。
- 运行器保留原参数、信号和超时。无参数的 cgroup_fj_function.sh、cgroup_fj_stress.sh 缺少必需参数。辅助程序的返回值还受信号时序影响。cgroup_regression_test.sh 有两个 30 秒压力段，标准单例 8 秒 TERM、12 秒 KILL 下仍退出 137。不能把下面的附加测试并入上表或标准分数。

## 单独验证

- RV、LA 的 glibc 盘挂载 v1 pids 后，执行 `cgroup_fj_function.sh pids`，各通过 9 项。双架构两套 libc 执行 `cgroup_fj_stress.sh pids 2 2`，最后一个参数分别取 none、one、each，三种模式全部退出 0。
- 双架构 glibc 独立执行完整的 cgroup_regression_test.sh，均通过 7 项、跳过 3 项。跳过来自缺少 /proc/sched_debug 和 /proc/lockdep。脚本自身清理出现 EBUSY。独立会话复测看到并发工作进程留下多层同路径挂载，第 7 项启动的 sleep 100 还通过标准输入持有 cgroup/0 目录。调用运行器现有的 ltp_cleanup.sh 回收该会话后，两架构的 /tmp 挂载均已清空，/proc/self/cgroup 只剩 0::/。
- [独立回归探针](cgroup_v1_probe.c) 使用两套 musl 交叉编译器加 `-static -pthread` 构建，仅在全新 QEMU 快照中以 root 执行。验证命名层级、目录与控制文件属性隔离、同树重命名、线程与进程迁移、21 次线程退出即时计数、10 次超限 fork 回滚、允许 fork 后的继承和回收、CLONE_NEWCGROUP 隔离以及 v2 归属不变。

## 适用范围

v1 目前只有 pids 实施资源限额。cpu、cpuset、memory 仅可参与层级和通用控制文件操作。release_agent 只读且不执行外部程序，notify_on_release 仅保存并继承标志。v1 在各 cgroup 命名空间中独立管理层级，尚未覆盖 Linux 对跨命名空间层级路径的全部映射。同步补丁基于 main 的 `61cd04f0` 做了应用检查和双架构基础特性离线 cargo check。该版本 main 的 v2 控制器集合与比赛分支有差异。

归档目录为 `~/eval/runs/20261225-ltp-fs-cgroup-1723c29d/`。执行 `bash check.sh` 核对 SHA256、重新生成 v8.tsv 并验证独立结果。v3 为旧基线，v8 为本轮最终构建。保留的中间构建诊断不参与对照统计。
