# BuildStorm 定向性能观测设计

## 1. 目标与边界

当前工具已能验证官方负载、计数及抽样 syscall 时延，但缺少低扰动 CPU 热点、真实调度时间线、
等待对象归因及正式编译窗口过滤。本轮在既有开发分支完成这四项；不改官方计分、编译参数或业务同步协议。

### 1.1 数据所有者

QEMU `Runtime` 继续拥有翻译采样点和插件生命周期，逐 CPU scoreboard 只承担回调前的内联筛选。
调度状态仍由 ax-task 拥有；观测只复制其已提交状态，不创建第二份调度状态机。
客户机进程与地址空间仍由 Starry 管理，探针只关联带身份及时间的事件；PENDING 在 syscall 返回或线程退出时删除，TARGETS 保留本次有界会话的代际身份，关闭 BPF map 后统一释放。

### 1.2 验收条件

qperf 同一固定负载的条件回调次数必须随门限降低，仍采集有效栈、零丢失和零采样错误；与原始插件、
无插件使用相同 QEMU 和冻结输入比较，不把减少样本数直接当作成本下降。
调度记录必须保留发生时的时间、CPU、稳定线程身份及状态语义；futex 必须区分操作、对象、返回值及分布。
编译窗口与进程树必须可选且可验证，运行器拒绝丢失、遗留关联和无法解释的身份。

## 2. CPU 采样

现有 `on_execute -> Profiler::sample` 在每个选中 TB 上读取时钟、尝试同一互斥锁；1 Hz 与 19 Hz
短测均约 59 秒，而无插件约 8 秒。默认改为逐 vCPU 内联计数达到门限才回调，真正采样仍由单调时钟限频。

### 2.1 筛选与所有权

复用 QEMU v11.1.1 的 `qemu_plugin_register_vcpu_*_exec_cond_cb` 和 scoreboard；
`callback_stride=1` 保留逐次回调用于对照，默认门限先取 256，实际成本用短测决定。
scoreboard 不缓存可因扩容失效的 entry 地址；所有访问通过 QEMU 的 entry 操作，只有执行完成后才能释放。
时间限频改为原子 deadline 竞争，避免每次候选都触碰互斥锁；不改变采样记录 v3 的布局。

### 2.2 采样解释与回滚

内联筛选会推迟采样机会，不能宣称是理想等间隔时间采样；报告同时给出门限、选中执行次数、回调次数和样本数。
先用多线程固定工作量核对动态计数及调用者，再检查两架构内核的短窗口栈与成本。回滚使用门限 1 或旧插件；
原始耗时及样本不混合。完整用户态符号化必须关联进程与映射，不能用单一 ELF 解释不同进程的同一地址。

## 3. 调度与同步

已有 `sched_switch` 使用有界延迟回放，当前导出的字段没有保留原始时间和 CPU，且 reason 不等于 Linux prev_state。
`SchedWakeRecord` 在队列提交后、释放任务锁后回调，捕获提交前的单调时刻；调度原子路径只允许预分配、有界、无分配的记录。

### 3.1 时间线

扩展事件时显式区分原始调度线程 ID 与用户 TID，传递发生时的时间和 CPU，保留原始 reason 名称。
唤醒事件与原有任务状态提交边界一致；不在运行队列锁内执行 BPF 或进行用户内存访问。
`NativeStream` 复用每 CPU 的 `DeferredSchedRing`，避免为每条高频事件执行解释器 BPF 和 perf 转发。
`OBSERVATION_DEMAND` 用单个原子位图区分三个旧事件与原生会话的需求，RMW 只修改对应 bit，避免关闭会话与旧消费者 attach 相互覆盖。
`DRAIN_LOCK` 保证原延迟 worker 与原生读取器仅有一个消费所有者；原生 fd 读出时仍回放已启用的旧 tracepoint 消费者。
打开 fd 需要初始 user namespace 的 CAP_SYS_ADMIN，第二次打开返回 EBUSY；最终打开文件引用释放后关闭钩子，失败或进程退出不依赖显式清理命令。
每 CPU 预分配 16,384 条记录，生产者在 IRQ 排除下只写当前 CPU 的环，原始 source_cpu 仅作为事件数据；Release/Acquire 发布和回收槽位。
槽位直接分配到堆上，避免大数组经过内核栈；每次读取及轮转都有上界。
关闭原生 fd 后有遗留记录时通知旧 worker。暂存溢出进入消费者完成判定，不能把丢失切换当作长阻塞或长运行。

### 3.2 futex 归因

入口采集 op、地址与作用域，出口分开记录成功、EAGAIN、超时及其他错误；每个对象提供次数、累计值、最大值和对数直方图。
等待时长包含阻塞，不等于 CPU 成本；用户调用点及调度时间线用于区分条件变量等待、锁竞争和唤醒后排队。
`Pending` 保存入口原始对象、操作及最多 8 帧无缺页用户栈；`syscall_return` 输出完成时长与原始有符号返回值，分析器分开记录 errno。
共享 futex 不能仅凭虚拟地址跨进程归并；无法取得共享键时保留进程作用域并明确不能合并。


`process_epochs` 按 fork/exec 的原始时间和代际 runtime ID 区分 PID 复用及地址空间变化；futex 对象与直方图键包含该 epoch，避免把不同进程的相同 PID/地址合并。

### 3.3 CPU 栈归因

`cpu::sample_irq` 使用已有 `InterruptedContext` 在原 timer IRQ 上采集，每 CPU 最多 20 Hz，深度最多 8 帧，固定循环上界。
用户帧通过项目 nofault 接口读取，缺页或坏 FP 只截断栈；当前 AArch64 syscall 用户 FP 路径仅有 PC，RV/LA 读取现有 backtrace registers。
IRQ 关闭区间可推迟采样，频率是机会采样上限，不是定时器编程或 PMU 计数。
`analyze-observations.py` 校验原始时间窗、gzip、计数和完成状态，按进程及 exec epoch 的映射快照关联 ELF。
内核符号化先检查启动入口运行地址与 ELF 一致；生成或删除的映像、捕获失败的映射保留 unresolved，不猜测符号。

## 4. 范围与验证

`Collector` 先读取一批原生事件，再完整消费各 perf 缓冲当次 head 快照。fork 的 perf 记录在子任务激活前
已发布，因此这时可以按代际身份与 fork 时间过滤原生批次，而不会漏掉迁移到另一 CPU 的快速子进程。
每次 perf 快照有环容量上界，不追逐无限增长的生产端。与目标无关的原生事件仅计数，不编码入结果。
消费按水位确认窗口内已发布记录，不等待持续产生新事件的全局队列永久清空；丢失、遗留 PENDING 和计数错误均拒绝通过。
保留的事件先存入有界 RAM，关闭原生 fd 后才编码 160 字节小端记录并压缩，避免观察期的压缩和文件 I/O。
上限 8,000,000 条，事件正文最多约 1.28 GB；Vec capacity 与重分配峰值可能更高，元数据单列已保留容量。
每 65,536 条输出一条进度；超限记 lost 并拒绝通过。窗口内数据驻留客户机 RAM，主机故障需重跑本轮；
完成后的原始数据与日志持续上传备份。BPF 输出同时检查 helper 返回值，避免最后一个失败输出没有后继 LOST 记录而漏报。

探针默认兼容现有全脚本模式，新增正式编译阶段和目标进程树选择，阶段边界使用客户机时钟。
`cargo-shim.sh` 只包装官方 `cargo xtask arceos build`，其他命令直接传递参数；官方脚本会重设 PATH，
因此准备镜像时保留 basename 为 cargo 的 rustup 别名，并在实际 Cargo 路径安装包装器。未知镜像布局拒绝准备，不改官方脚本。
`VENUOS_COMPILE_PROFILE` 在目标命令启动前取消，避免递归插桩；观察窗口包含目标命令及其派生后代，不包含准备、采集器加载与数据导出。
官方脚本的 elapsed_s 仍会包含观测器启动和导出，属于诊断轮，不能作为优化计时。
fork 事件在 staged_task.activate 之前发布，使快速子进程也在运行前纳入 BPF 过滤。
fork/exec/exit 身份来自既有所有者；进程映射与符号绑定保存到输出，不把宿主串口接收时刻当作精确内核事件时间。

### 4.1 回归与成本

`observability_health` 每次非缓存查找创建一份不可变快照，借用既有 `SeqObject` 分段读出；不能在
`read_at` 内重新读取动态计数，因为 VFS 在一次 read(2) 中也可能多次调用它。自检保留同一个 fd，
运行 32,000 次受控调用后重新读取并要求完全一致，同时新打开的 fd 继续取得新水位。
该用例在旧内核稳定报 `health snapshot changed while its file was open`，LA 修复后通过。

修复先以原实现的确定性失败证明，再以相同用例在 RV/LA 验证；复用现有 qperf 与静态探针运行入口。
Rust 格式化、定向 xtask Clippy 和必要的真实 QEMU 运行通过后提交，每个里程碑推送并保留原始数据。
性能轮与诊断轮分离；完整负载需要后台运行时记录监督状态、哈希、配置和实际绑核。

### 4.2 风险与审查

本轮包含 FFI、并发及调度观测边界，按高风险管理，合入主分支前需领域审查。测试与性能数据不替代安全证明。
任何阶段失败保留数据与失败状态，其他阶段不能把局部通过写作四项全部完成；必要的上游接缝同提交登记。

## 5. 运行与产物

`buildstorm-profile.py` 的 `prepare` 通过 xtask 构建并冻结同一份内核、符号及镜像；`observe` 模式在正式
Cargo 命令处启动探针。此模式用于归因，采集完成前不要用它的官方 elapsed_s 判断优化收益。

### 5.1 双架构回归

`check.sh` 使用外部 Starry QEMU 测试入口，在 8/12 vCPU 上验证 32,000 次受控调用、错误返回配对、
有界原始事件、快速 fork/exec、Cargo 参数转发、连续采集及 SIGKILL 后再次打开。客户机脚本把大块数据
暂存文件，只串口输出元数据和通过标记，避免测试终端逐字节匹配大量 base64；采集逻辑及丢失门禁照常执行。

```sh
bash venuos/probes/syscalls/check.sh riscv64
bash venuos/probes/syscalls/check.sh loongarch64
python3 venuos/scripts/test_observations.py
```

完整原始记录通过冻结性能运行器收集，保持性能运行与功能验证两条证据的目的清楚。
`observe-smoke` 在同次启动运行 32 线程自检、进程树及 Cargo 代理验证，保留三份完整数据；
正式编译使用 `--mode observe`，其余参数不变。

```sh
python3 venuos/scripts/buildstorm-profile.py prepare --arch la64 --node 1 --output /tmp/observe-input
python3 venuos/scripts/buildstorm-profile.py run --arch la64 --node 1 \
  --prepared /tmp/observe-input --output /tmp/observe-smoke --mode observe-smoke
python3 venuos/scripts/analyze-observations.py /tmp/observe-smoke/la64-1/console.log \
  --output /tmp/observe-analysis --arch loongarch64 \
  --kernel-elf /tmp/observe-input/assets/la64/starryos --image /tmp/observe-input/rootfs.img
```

### 5.2 协议与分析

`Event` 是 20 个小端 u64，共 160 字节。头部为 kind、原始 timestamp_ns、root namespace pid_tgid、
代际 runtime ID，随后为八个事件字段与八个栈地址。kind 1 是 syscall，2 是切换，3 是唤醒，4 是 CPU，
5 是 fork，6 是 exec；fork 的 subject 是子任务，identity 是父任务，exec 最后八字存放路径前缀。
格式 1 的元数据显式携带时窗、事件数量、分类、源端及传输丢失计数；内核健康接口 schema 为 2。

分析产物的用途由 `analyze`、`distributions` 与 `symbols` 控制：

| 文件 | 含义 |
| --- | --- |
| `events.gz`、`mappings.gz` | 保留的原始事件及带 capture_ns 的映射快照，作用域外的过滤数量单列 |
| `report.json` | 时窗、过滤数量、线程运行/阻塞/就绪时间、样本与终止原因、输入哈希 |
| `scheduler-events.tsv` | 已保留事件的原始时序；旧全局流也可分析，汇总再按时窗及目标过滤 |
| `cpu.folded` | 按进程及用户/内核区分的 CPU 样本栈，权重为样本数 |
| `futex-objects.tsv`、`futex-histogram.tsv` | 对象、原始 op、作用域、errno、调用点及抽样时延分布 |
| `futex-call-sites.folded` | futex 用户调用点，权重为采样完成次数，不能作为 CPU 占比 |

CPU 停止原因 0 表示达到深度上限，1 表示正常终点或无效下一 FP，2 表示无法读取帧，3 表示跨权限地址。
深度上限与无法读取都可能截断；无法区分的正常终点/坏 FP 单独计数，不宣称恢复了完整调用链。
分析器拒绝非零丢失、未配对调用、不完整导出、计数不符及缺少本次完成标记，不能借用后续运行的 PASS。
初始 PID namespace 下以 root 运行；共享 futex 缺少物理共享键，保留进程作用域并标记 `shared-unmerged`。

## 6. 验证边界

四项能力已经有短窗口端到端数据，成本结论仍需由独立对照证明。qperf 的调优与限制见
[QPERF-TUNING.md](QPERF-TUNING.md)，不能把 syscall-only 的约 4.6% 开销沿用到新观察器。

### 6.1 已有结果

两架构 `check.sh` 均通过，覆盖 32,000 次调用的完整返回配对及零丢失、树过滤与编译阶段包装；
`cargo xtask clippy --package starry-kernel --package ax-task --package ax-runtime` 的 106 项检查全部通过。
独立探针双架构 Clippy、Python 分析的区间/过滤/错误归因及损坏传输拒绝测试也通过。
最终代码 `365a4e37` 的 LoongArch 原始数据位于 `logs/observability-20261118/raw-final-la64/`。
`analysis-0/report.json` 在 3.825 s 自检窗口中识别 32 个目标线程、93,779 条已过滤事件、
366 个 CPU 样本（21 用户态、345 内核态）和 130 条 futex 完成记录。
源端及传输丢失、窗口外事件和调度未知转换均为 0；CPU 及 futex 保存的帧均在匹配的 ELF 中解析，
其中 51 个 CPU 样本达到 8 帧上限。进程树窗口的 `analysis-1` 保留 993 条事件，
`analysis-2` 则验证编译包装器转发参数；该窗口执行的是 echo 替身，不是正式编译。
同一输入还实际运行了镜像中的 Cargo rustup 代理。RISC-V 最终集成自检保留 87,074 条事件、
432 个 CPU 样本，零丢失。上述结果是功能数据，不代表正式编译热点，也不证明该采样策略无偏。

最终内核的 Clippy 另有 72 项检查通过，独立探针两架构 Clippy、进程树过滤组件测试及三项主机分析测试通过。
完整内核自检的 LA 249 项、RV 247 项通过记录早于最后的环形队列容量与分配调整，
最终队列实现由两架构探针集成检查覆盖，不把旧内核自检报告当作最终提交的完整证明。
检查日志及哈希汇总在 `logs/observability-20261118/validation.json`。

原始运行、失败样本及恢复所需二进制保存在 `logs/observability-20261118/`，通过独立
`backup/performance-20261117` 分支持续备份。系统探测中的 `BPF_BTF_LOAD`、`BPF_LINK_CREATE` 和未支持 map 的
提示来自 Aya 功能发现；普通 LD_IMM64 的 src=0 被依赖误记为 relocation 错误仍是现存日志问题，本轮未扩大补丁范围。
最终有效性由丢失、配对、原始协议和进程返回值共同判定。

### 6.2 尚未证明的内容

正式编译窗口的 CPU/调度/futex 联合观测成本、多个门限的三轮中位数、足够低的 CPU 采样扰动仍未证明。
2026-11-18 18:11 已启动 `logs/observability-20261118/formal-cost-la64/` 的后台单轮对照，
由 `supervisor.py` 串行调用 `buildstorm-profile.run` 的 control 与 observe 模式，完成后执行主机分析。
两轮复用 `prepared-final-la64` 中源码提交 `365a4e37` 的内核、镜像和官方 QEMU 10.0.2，
固定 LA 12 vCPU、8 GiB、宿主 NUMA node 1 的独立物理核；实际核号在各轮 `affinity.json` 中核对，
没有强制 NUMA 内存绑定。该批次已结束且联合轮失败，回收结论见第 7 节。以 `status.json` 的 complete 和有效 `comparison.json` 为完成依据，
运行中的日志不作为成本结论。官方 observe 耗时包含装载、导出；原生窗口排除它们但边界不同，
报告分别列出，单轮也不能代替三轮中位数。

8 帧 FP 栈有明确截断边界；没有 FP 的代码、JIT/运行中生成或删除的映像及缺失映射仍可能 unresolved。
新采样从现有 timer IRQ 取得机会，长 IRQ-off 区间会推迟采样；它不是硬件 PMU 或理想等间隔 CPU 时钟采样。
标准库增量入口选中 17 个依赖包，15 个通过。`ax-block` 的三项分区增长测试因缺少 `sfdisk` 失败；
`ax-fs-ng` 的 root 增长测试得到 48 MiB 而预期 96 MiB。修改前的独立检出（仅注释触发相同选择器）
复现相同两个失败包；本次直接改动的 ax-task、ax-runtime 和新增开关测试均通过。
基线选择器补丁及提交见 `logs/observability-20261118/std-baseline-*`，根日志为 `venuos-observability-std-baseline3.log`。
合入主分支前仍需要并发、IRQ 与 unsafe 领域审查。

### 6.3 系统调用复核范围

本轮在既有入口旁新增观测，不重做完整 Linux ABI 验收。以下编号在 RV64/LA64 相同；普通创建、exec、
futex 等路径已有本轮实际运行，但没有全参数 Linux 差分回归，不能把观测功能通过扩大成整项兼容结论。
新增 debugfs 节点是项目诊断协议，Linux 没有同名节点，表中的“无法确认”不表示该诊断协议未通过功能验证。

| 系统调用/编号 | Linux 基准与稳定链接 | Linux 可观察语义 | StarryOS 入口与调用链 | 实现结论 | 测试与证据 |
| --- | --- | --- | --- | --- | --- |
| clone/RV64=220,LA64=220 | [v6.12.116 fork.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/fork.c) | 按 flags 共享或复制状态，成功发布子任务后可调度；创建错误不能留下已运行子任务。 | sys_clone → CloneArgs::do_clone → do_clone_in_cgroup → 事务提交、fork 观测 → staged_task.activate；任务/进程所有者保持不变。 | 无法确认 | 双架构 32 线程创建与快速子进程树通过；全 flags/错误顺序未做 Linux 差分。 |
| clone3/RV64=435,LA64=435 | [v6.12.116 fork.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/fork.c) | 结构长度、尾部字节及 flags 校验后创建，错误无创建副作用。 | sys_clone3 → Clone3Args 转换及 cgroup 查找 → do_clone_in_cgroup → 同一已提交 fork 观测；参数校验入口单独保留。 | 无法确认 | 公共创建路径已运行，未新增 clone3 的直接系统调用差分。 |
| execve/RV64=221,LA64=221 | [v6.12.116 exec.c](https://github.com/gregkh/linux/blob/v6.12.116/fs/exec.c) | 成功替换当前映像并进入新入口；失败返回原调用映像。 | sys_execve → 路径/FD 解析 → do_execve → set_exe_path → cpu::exec；观测读取已提交的进程路径。 | 无法确认 | 双架构 shell/echo/静态探针 exec 与树过滤通过；权限、信号、重启等全语义未重新验收。 |
| execveat/RV64=281,LA64=281 | [v6.12.116 exec.c](https://github.com/gregkh/linux/blob/v6.12.116/fs/exec.c) | flags、dirfd 与 AT_EMPTY_PATH 决定对象，成功后替换映像。 | sys_execveat → flags 检查及 resolve_at → do_execve → 同一进程级 exec 观测。 | 无法确认 | 公共 exec 提交路径有运行证据；未新增 execveat flags/FD 的直接差分。 |
| futex/RV64=98,LA64=98 | [v6.12.116 futex/syscalls.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/futex/syscalls.c) | op 区分等待/唤醒，私有与共享键不同，返回值和 errno 由操作及竞争状态决定。 | trace_sys_enter 快照参数及有界 nofault 用户栈 → sys_futex 原实现 → trace_sys_exit；PENDING 由当前任务配对。 | 无法确认 | 实际 WAIT_BITSET、WAKE、EAGAIN 等已记录并形成对象分布；未重新证明所有 futex 操作的 Linux 兼容性。 |
| openat/RV64=56,LA64=56（诊断节点） | [v6.12.116 open.c](https://github.com/gregkh/linux/blob/v6.12.116/fs/open.c) | 路径、权限与设备 open 成功后分配 fd，打开文件描述由共享引用拥有。 | sys_openat → do_open → DeviceOps::open → NativeStream；初始 user namespace CAP_SYS_ADMIN 门禁，DRAIN_LOCK 保证独占。 | 无法确认 | 双架构第二次打开确认为 EBUSY；节点为项目扩展，未对 Linux 同名协议做兼容声明。 |
| read/RV64=63,LA64=63（诊断节点） | [v6.12.116 read_write.c](https://github.com/gregkh/linux/blob/v6.12.116/fs/read_write.c) | 按 fd 与访问权限读出字节，可有短读。 | sys_read → File 读出 → NativeStream::read_at；单消费者读取 160 字节整数倍，空队列返回 0。 | 无法确认 | 原始传输、gzip、事件计数、零丢失与主机分析通过；此轮询协议不等同 Linux trace_pipe。 |
| close/RV64=57,LA64=57（诊断节点） | [v6.12.116 open.c](https://github.com/gregkh/linux/blob/v6.12.116/fs/open.c) | 移除描述符，最后一个打开文件引用释放资源；进程退出也回收描述符。 | sys_close → 描述符表移除 → 最终 File::drop → DeviceOps::close → NativeStream，关闭会话自己的需求 bit。 | 无法确认 | 双架构连续采集及 SIGKILL 后再次打开通过；Linux 无同名设备 release 协议。 |

## 7. 正式编译回收结果

2026-11-18 的 `formal-cost-la64` 已结束，控制轮通过，联合观测轮失败。原始日志和恢复脚本保存在
`logs/observability-20261118/formal-cost-la64/`，恢复产物位于 `recovery-invalid/` 并显式标记 `valid=false`。
生产分析器 `read_run` 仍拒绝该输入，没有放宽零丢失与完成标记门禁。

### 7.1 完整性与开销

两轮 manifest 的源码提交、内核、QEMU、镜像一致；重新计算的输入哈希以及两份冻结内核哈希全部匹配。
两轮实际使用 node 1 的 CPU 90、92 至 112，模拟器使用 114、116，12 vCPU 与 8 GiB 配置相同。
控制轮官方结果为成功，联合轮虽完成 Cargo 编译并生成 1,714,568 字节产物，探针最终返回错误，
官方标记为 `ok=false rc=1`。外层脚本的 `BUILDSTORM_SCRIPT_EXIT=0` 不能覆盖这一失败。

| 口径 | 控制轮 | 联合观测轮 | 解释 |
| --- | --- | --- | --- |
| 官方外层 elapsed | 1489.31 s | 1993.05 s，失败 | 增加 33.82%；包含装载、导出，不能作为有效计分结果 |
| axbuild 内部阶段 | 1460.81 s | 1499.36 s | 同名阶段增加 2.64%，仅为本次失败采集下的单轮诊断值 |
| 原生观测窗口 | 无 | 1538.140 s | 与控制轮官方边界不同；差值 3.28% 不能作为纯插桩开销 |
| 整轮宿主耗时 | 1617.838 s | 2123.672 s | 含启动、预编译和导出 |

联合轮外层比原生窗口多 454.910 s，包括边界、装载和导出成本，现有时间标记不能进一步精确拆分。
`recover.py` 流式回收并验证 Base64、压缩长度、gzip CRC、160 字节记录对齐、分类计数和内核链接地址。
EVENTS 为 123,530,410 字节压缩数据，解压后恰为 8,000,000 条记录；MAPPINGS 为 119,250 字节。
传输文件完整，但采集不完整：

| 问题 | 证据 | 影响 |
| --- | --- | --- |
| 客户机记录上限 | `Sink::record` 在 count 大于 8,000,000 后拒收；309,196 次拒收恰等于 metadata.events 减实际记录数 | `events=8,309,196` 表示尝试记录数；`lost` 包含容量拒收，并非全部是 perf 丢包 |
| 内核源端队列溢出 | `deferred_dropped_delta=1,269,662` | 丢失时刻、类别未分列，不能证明保留前缀无缺口 |
| 后段没有保存 | 最后记录距开始约 1018.862 s，全窗口 1538.140 s | 约后 519 s 没有记录，保留时跨度仅约 66.24% |
| 正式完成门禁失败 | 无 OBSERVATION_PASS/PROFILE_PASS，官方 `ok=false` | 不生成有效 comparison，不报告全程调度或等待占比 |

已保存的分类计数之和与 metadata.kinds 完全一致，窗口外记录为零。
根据当前计数逻辑，309,196 已全部由容量拒收解释，未显示额外 collector transport loss；
最终错误文本 `perf transport lost` 混合了来源，下一轮应拆分计数。
容量达到上限后 fork 也不再更新 targets，之后新子任务可能被归为树外，不能把拒收数当作全部遗漏量。

### 7.2 性能线索与下一轮条件

`recovery-invalid/cpu.folded` 与 `hotspots.json` 仅用于失败样本诊断。
保留 CPU 样本 47,024 个，其中用户态 20,042、内核态 26,982；22,151 个达到八帧上限，
符号解析仍有 14,658 个 unresolved 帧出现次数。这些计数不能换算成正式编译 CPU 时间比例。

| 线索 | 保留样本中的证据 | 可采取的下一步 |
| --- | --- | --- |
| 缺页路径 | 12,851 个内核栈包含 `MmPin::handle_page_fault_with_available_memory`；12,231 个包含 `handle_user_page_fault`，两者重叠 | 优先增加缺页类型、页分配/清零、映射与 TLB 操作的分阶段计数，验证慢路径来源 |
| IRQ/抢占边界 | 叶符号 `crmd::set_ie` 5540 次、`exit_scheduler_frame_guard_inner` 5221 次，另有 preempt_exit 路径 | 定时器可能延迟至开中断后触发；不能把边界符号样本占比当作函数耗时，应以有界区间测量交叉验证 |
| 用户编译器 | 可解析 jemalloc 分配、rustc 类型实参及类型驻留路径，但分散且存在未解析地址 | 待完整、分阶段样本后再排序；当前无单一已证实用户态瓶颈 |
| futex | 仅 51 个完成样本，最长 WAIT_BITSET 约 1.737 s，另有约 0.501 s 超时 | 无法推断锁争用或关键路径损失，也不据此重复“99.87% 等待即锁瓶颈”的解释 |

保留记录的 99.40% 是切换与唤醒，读取的 native 记录有 73.42% 被记为树外；
后者受 targets 截断影响，不能直接当作完整作用域统计。数据量问题集中在全量调度事件。
下一轮应先拆分源端、传输和容量丢失计数，保证树身份跟踪独立于存储容量；
在生产端尽早过滤目标任务，并对长负载采用在线聚合或明确的短时间窗，CPU 与全量调度可分开采集。
不能抽掉任意调度边后继续计算完整等待时延，也不能只把内存上限调大就宣称解决源队列溢出。
修复后须在同一冻结输入上重新取得零丢失采集，再评估完整观测成本与热点；本轮不自动重跑相同失败配置。

## 8. 分段采集设计

本次复用现有独占流和进程树探针，在用户态增加延迟开始、限时关闭窗口。直接扩大八百万条上限不能解决
源端队列溢出；边采边压缩会与编译争用 CPU、磁盘，因此选择单次完整编译只记录一个短窗口，结束编译后导出。
现有内核读取已轮转 CPU、每 CPU 限量读取；本次先不改变内核队列协议。

### 8.1 所有权与边界

主线程启动完整负载，持续保留 fork/exec 身份跟踪，通过消息请求采集线程开启或关闭原生流。
采集线程独占流、记录、映射和窗口状态，确认开启后主线程才挂载 syscall entry；结束时先卸载 entry，
采集线程排空结束水位并关闭流，返回确认。syscall return/exit 保留到负载完成，跨窗口调用单独计数，
不混入完整时延。旧整轮模式保留；新窗口元数据与分析器同步升级，缺少窗口、丢失、负载失败均拒绝成功。
进程树身份独立于存储容量，生命周期事件可在窗口前保存，分析器据此识别早已存在的子进程。

### 8.2 验证与运行

窗口模式预分配有界事件内存，避免活动窗口中的向量扩容；容量拒收、传输损失、源端损失分别报告。
组件测试证明容量耗尽仍更新身份且记录数只统计已保存事件，窗口过滤保留生命周期并排除边界调用。
双架构 QEMU 验证延迟窗口、窗口前产生的子进程、窗口结束后负载继续以及失败退出传播。
随后用冻结 LA 输入分别运行前、中、后 30 秒窗口，串行保持核配置相同；独立运行不把导出成本传入下一段。
各窗口独立通过零丢失与文件完整性检查后才分析，不把窗口结果相加当作全程时间。

### 8.3 运行接口

`venuos-profile --observe --window-start N --window-seconds D -- COMMAND` 以启动负载命令前记录的单调时钟为原点等待 N 秒，
采集至少 D 秒后关闭；由于调度和控制消息存在延迟，实际边界以元数据为准。
窗口要求显式命令、正持续时间；负载在窗口开始前或窗口完成前退出都判为失败。
`--phase` 仍只是标签。窗口使用格式 2，保留窗口外 fork/exec 作为身份上下文，详细事件只保留窗口内部分。
`boundary_syscalls` 单列跨右边界的完成调用；在打开 syscall entry 前开始的调用不进入采样。
主机报告的 `window_boundary_counts` 将缺少窗口前阻塞记录、窗口结束仍在运行的任务单列，
不把这些边界片段补成完整等待时间。旧格式 1 的整轮输入仍可分析，丢失门禁保持严格。

冻结镜像中的 Cargo 包装器通过 `VENUOS_WINDOW_START`、`VENUOS_WINDOW_SECONDS` 转发窗口参数。
后台批次入口复用 `buildstorm-profile.run`，每一轮完成官方编译、原始数据分析、窗口实际时间及 CPU 样本检查后
才进入下一段；出现丢失、输入不一致或窗口未触发即停止批次。

```sh
python3 venuos/scripts/buildstorm-windows.py --arch la64 \
  --prepared venuos/logs/windowed-20261118/prepared-la64 \
  --output venuos/logs/windowed-20261118/segments-la64 \
  --starts 30 700 1250 --seconds 30
```

本轮先采用按时间偏移触发的短联合窗口；偏移来自上一轮约 1489 秒的控制结果，并非稳定的语义阶段边界。
跨版本比较须结合编译日志中的实际进度，不能假定同一秒总在编译同一 crate。
窗口预留 2,000,000 条记录空间（320 MB），fork 身份更新先于容量检查。
源队列仍是现有实现，短窗口和预留容量不能保证消除突发拥塞，因此正式分段零丢失仍需实际批次证明。
关闭窗口后 syscall return/exit 继续配对、fork/exec 继续维护身份，最终负载结束才压缩导出；
因此整轮官方耗时包含工具成本，不能作为无插桩计分轮。

### 8.4 本轮验证与后台批次

源码 `c3bf612` 的双架构探针 Clippy、三个宿主组件测试、四个主机分析测试通过。
容量计数回归在旧实现上得到 8,000,001 而预期 8,000,000，修复后通过。
双架构 `check.sh` 的延迟窗口、负载继续执行及提前退出拒绝均通过；LA/RV 窗口分别记录 988/553 条事件，
源端、传输与容量丢失均为零。项目格式化、脚本语法和接缝检查通过；本次仅修改 `venuos/`，没有内核改动。

最终冻结输入为 `logs/windowed-20261118/prepared-la64/`，记录干净源码提交与所有输入哈希，
内核 ELF 与此前控制轮相同。官方镜像上的完整原始验证位于 `raw-smoke-la64/analysis-window/`：
格式 2 保存 126 条事件，其中窗口内 108 条、生命周期上下文 18 条；16 条原生事件涉及窗口开始前已存在的任务。
实际窗口 1.017 s，调度未知转换为零，两个缺少窗口前阻塞记录的唤醒单列为边界。
唯一 CPU 样本有一个未解析帧，因此这批短验证只证明窗口与身份链路，不作为符号完整率或热点依据。

2026-11-18 20:14 启动 `logs/windowed-20261118/segments-la64/` 后台批次，依次运行
30–60、700–730、1250–1280 秒窗口，每次均从冻结镜像启动完整编译。
`plan.json` 保存输入与计划，`status.json` 保存当前窗口或失败原因，`completed.json` 只登记已通过的窗口。
实际开始时差和窗口持续时间均由客户机时钟核验；批次不重新计算无插桩开销，也不把短窗相加外推全程。
原始验证日志、输入及后台批次通过既有备份进程持续推送至数据分支。

### 8.5 三段正式编译结果

后台批次已完成，`segments-la64/status.json` 为 complete，三个官方编译均 `ok=true`、退出 0，
源码提交、冻结内核/镜像/QEMU 哈希及宿主 CPU 放置一致。`analyze-observations.py` 对每段的
原始 Base64、gzip、事件布局、数量与完成标记完成严格验证；源端、传输、容量拒收均为零。
`segments-la64/summary.json` 保存逐段数值和分析报告哈希，原始压缩事件、映射及 console 均单独保存。

| 相对编译启动的窗口 | 官方整轮 elapsed | 窗口内事件 | CPU 样本（用户/内核） | 就绪等待样本 P95 | 丢失 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 30–60 s | 1607.13 s | 79,224 | 721（181/540） | 0.192 ms | 0 |
| 700–730 s | 1476.28 s | 517,366 | 1,987（471/1,516） | 0.164 ms | 0 |
| 1250–1280 s | 1551.99 s | 413,581 | 3,204（1,702/1,502） | 0.204 ms | 0 |

共保存 1,010,171 条窗口内事件和 5,912 个 CPU 样本。后两段调度量明显高于前段，但三个窗口
来自三次独立完整编译，不能把数量直接解释成同一次编译各阶段的耗时变化。
窗口边界的任务运行和醒来状态分别标记；三个窗口的非边界调度未知转换都为零。
CPU 栈中 `MmPin::handle_page_fault_with_available_memory` 分别出现在 137/540、693/1516、
751/1502 个内核样本中，表明缺页路径是优先核查的候选。内核叶符号中频繁出现开中断和抢占退出，
当前定时器机会采样可能在重新开中断时触发，不能把叶样本比例当成这些函数的真实 CPU 耗时。
用户栈分别有 83、473、1787 个未解析帧出现次数；部分栈达到八帧限制。

三个窗口的 `futex-objects.tsv` 都没有样本。当前官方包装器使用 `--sample-every 1024`，
短窗口中的已完成 syscall 样本数分别仅为 9、0、0，无法从这些文件判定是否存在锁瓶颈。
三轮整次 elapsed 不同，窗口位置、工具准备、内核计时及负载波动混在一起；没有每段配对控制轮，
因此不能把其中任何一轮与早先单轮控制值直接换算为严格插桩开销。
下一轮若要确认缺页或锁影响，应分别采集缺页子步骤/内存故障类型，以及提高 futex 完成样本密度，
并以同一冻结输入作配对控制；全窗口零丢失门禁继续保留。
