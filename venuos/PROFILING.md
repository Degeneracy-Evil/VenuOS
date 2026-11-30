# BuildStorm 性能探测

全程、计时段和非计时段的深栈火焰图及分层采集入口见 [FLAMEGRAPHS.md](FLAMEGRAPHS.md)。

## 1. 无探针基线

`scripts/buildstorm-baseline.py` 冻结两架构 ELF、启动二进制、符号表、initramfs、QEMU 和磁盘镜像哈希，
按 RV1、LA1、RV2、LA2、RV3、LA3 串行执行官方脚本。每轮使用新磁盘快照，LA 另有独立 ESP 和变量盘。
构建产物复制后才启动计时，因此修改工作区或运行其他构建不会替换正在测试的内核。

### 1.1 本轮后台批次

2026-11-17 的批次位于 `logs/baseline-20261117-164320/`，冻结提交为
`4a58aa5ef3f2afdd09d1dcbc0f679a5d5708d2e4`。RV 固定 8 vCPU、LA 固定 12 vCPU，均为 8 GiB，
使用官方 QEMU 10.0.2、官方镜像和 virtio-blk 接线。六轮均已完成，官方脚本退出码均为 0。RV 三轮为 2115.30 / 2105.51 / 2090.13 s，
中位数 **2105.51 s**；LA 为 1425.24 / 1405.01 / 1434.58 s，中位数 **1425.24 s**。

`manifest.json` 保存启动输入哈希与宿主 CPU 集合；`status.json` 指向当前轮次和 QEMU PID。
`rounds.json` 为已完成轮次的事实记录，`summary.tsv` 为其表格形式；默认批次只有六轮全部成功后才生成
`summary.json` 中的架构中位数。每轮的 `console.log`、`cmd.txt`、`host.tsv` 和 `judge.txt`
分别保存客户机输出、启动命令、宿主采样和官方 judge 结果。

### 1.2 运行约束

本批次预留 16 个物理核及其可用硬件线程给 QEMU，其余 CPU 用于工具验证。
CPU 集合写在 `baseline_cpus` 和 `tool_cpus` 中；并行工具检查仍共享内存与存储，因此不能把宿主描述为完全空闲，
也不能直接把本批次与以前未固定宿主 affinity 的数字解释为内核优化收益。后续优化对照必须复用同样的配置。

启动新批次前先用项目入口构建两个竞赛配置，再运行后台监督器：

```sh
. venuos/env.sh
cargo xtask starry build --config venuos/configs/build-riscv64-qemu.toml
cargo xtask starry build --config venuos/configs/build-loongarch64-qemu.toml
nohup python3 venuos/scripts/buildstorm-baseline.py \
  --output venuos/logs/baseline-<date> >venuos/logs/baseline-<date>.log 2>&1 &
```

计时启动复用竞赛侧已有 `run-qemu.sh`。`xtask --fixed-elf` 会校验 ELF 与当前源码的新构建相同，
不能承载工作区继续修改时仍使用旧冻结内核的后台批次；这里的特殊运行配置只启动冻结产物，不绕过前面的项目构建入口。

监督器等待真实 shell 提示符后发送官方命令，必须同时看到工具链、minibuild、编译成功、正确核数和
脚本退出码 0 才记为成功。超时、缺少标记或提前退出会终止后续轮次。需要停止当前已启动批次时，
对该批次 `supervisor.pid` 对应的进程组发送终止信号；中止批次不能作为完整基线。


### 1.3 vCPU 绑定

`venuos/scripts/qemu_pinning.py` 使用宿主 sysfs 的 `(physical_package_id, core_id)` 和
`thread_siblings_list` 分配完整物理核。每个 vCPU 只使用一个逻辑 CPU，同一核的其他 SMT 线程留空；
模拟器主线程和 I/O 辅助线程另用两个物理核。所有核位于同一个 NUMA 节点，容量不足时失败，不跨节点凑数。
当前 affinity 或 cpuset 无法使用全部 SMT 兄弟线程的核不会被选择。

启动器先以 `-S` 暂停 QEMU，显式启用 `tcg,thread=multi`，通过
[QMP query-cpus-fast](https://github.com/qemu/qemu/blob/v10.0.2/qapi/machine.json)
取得 `cpu-index` 对应的宿主 `thread-id`，用 `sched_setaffinity` 逐线程绑定、回读检查后才发送 `cont`。
运行中每 0.5 秒检查一次，将新建的非 vCPU 辅助线程归到模拟器核；新线程在检查前可能短暂继承创建者的 affinity。
`affinity.json` 保存 QEMU PID、vCPU/TID/CPU 映射、全部预留 SMT 线程和启动时的回读结果。
基线监督器据此采样真正的 QEMU PID，而不是启动器进程。

`reserve_cores()` 用文件锁协调本用户通过该启动器分配的核，QEMU 退出并被回收后才释放锁。
此外会扫描现有 `qemu-system-*` 的各线程 affinity，避开尚未使用本启动器的 QEMU 核池。
这不等于系统 cpuset 独占：其他构建进程仍应使用所有 `reserved_cpus` 的补集，其他用户或宿主进程也可能在这些核上运行。

本机暴露 2 个 socket/NUMA 节点，各 45 核、每核 2 线程，两个节点各有独立 L3 域；容器 CPU quota 为
144 个逻辑 CPU，内存上限 1000 GiB。建议 RV 放 node 0、LA 放 node 1，各运行一个实例。
本环境自身运行在 KVM 上，暴露的核心拓扑不能证明外层宿主已给它独占硬件核。
启动器只绑定 CPU，没有强制 NUMA 内存绑定；内存带宽、磁盘、功耗和外层宿主调度仍可能产生干扰。

### 1.4 并行批次

`buildstorm-baseline.py --arch` 为单架构建立独立冻结资产和结果目录，单个监督器仍串行跑该架构三轮。
与 `--pin-vcpus --node` 组合后，可以同时运行 RV 和 LA 两个监督器，各自完成三轮并生成自己的 `summary.json`。
先完成第 1.2 节的两个项目构建，再从仓库根目录启动新批次：

```sh
pin_batch=$(date +%Y%m%d-%H%M%S)
mkdir -p venuos/logs
nohup python3 venuos/scripts/buildstorm-baseline.py --arch rv64 --pin-vcpus --node 0 \
  --output "venuos/logs/pinned-rv-$pin_batch" >"venuos/logs/pinned-rv-$pin_batch.log" 2>&1 &
nohup python3 venuos/scripts/buildstorm-baseline.py --arch la64 --pin-vcpus --node 1 \
  --output "venuos/logs/pinned-la-$pin_batch" >"venuos/logs/pinned-la-$pin_batch.log" 2>&1 &
```

`baseline-20261117-164320` 批次已按原来的串行核池配置完成；新绑核方式属于另一组实验口径，
不与旧轮次混算中位数。新批次的 `manifest.json` 标记 `affinity_mode=qmp-vcpu`，每轮保存实际分配的
`affinity.json`；不同轮次的实际核号应核对，不能将自动分配理解为跨轮次永久占用同一组核。
性能对照需保持内核、绑核方式、并发数与 NUMA 放置一致；CPU 集合不重叠并不能证明并行计时等价于串行计时。

本机已用两个真实 QEMU 10.0.2 做短启动验证：RV 的 8 个 vCPU 使用 CPU 32、34、…、46，
模拟器使用 48、50；LA 的 12 个 vCPU 使用 90、92、…、112，模拟器使用 114、116。
逐个 TID 回读 affinity 一致，两组预留的 SMT 兄弟线程不重叠，也避开当前基线的 CPU 0–31。
证据位于 `logs/pinning-smoke-20261117/`。这是线程绑定与并发启动验证，不是并行 BuildStorm 的无干扰性能证明。

租约冲突、SMT 排除、NUMA 容量和真实进程 affinity 的通用回归使用
`python3 -m unittest discover -s venuos/scripts -p 'test_qemu_pinning.py'`，已接入 `check-ci.sh`。
另已验证基线控制器对实际 QEMU PID 采样、超时失败和子进程回收。
`--frozen-from <旧批次>` 会校验并复制原内核资产，同时核对原 QEMU 与镜像哈希，用于只改变运行配置的对照。

### 1.5 并行计时筛查

2026-11-17 的 `logs/parallel-check-20261117-201233/` 复用上述六轮批次的冻结内核与原始镜像，
RV/LA 各跑一次、同时运行，分别绑定 node 0/1。预先定义相对原中位数的 ±2% 为单次筛查范围；
若超过范围，先做相同绑核的串行对照，区分绑核、NUMA 与并行的影响，不直接把差异归因于并行。
本次未启动其他构建或 QEMU，实验计划保存在 `experiment.json`，两架构均通过官方判定。
RV 用时 2138.22 s，相对串行中位数增加 1.55%；LA 为 1407.09 s，减少 1.27%。
`compare-buildstorm.py` 核对两组内核、QEMU、镜像哈希与核数、内存一致后，写入
`comparison.json` 和 `comparison.tsv`；两者均在预设范围内，后续研发采用两架构并行。

旧基线使用进程核池，新配置逐 vCPU 固定核心，因而本轮筛查评估的是新并行配置的总体计时变化。
即便结果位于范围内，也只能说明该次没有观察到明显退化，不能证明并行与串行完全等价。

## 2. 工具边界

宿主资源统计、QEMU 指令采样和客户机 eBPF 观测回答不同问题。不能把宿主 QEMU 的硬件事件
解释为客户机的周期数，也不能把插入探针后的官方脚本耗时放入无探针基线。

### 2.1 宿主与 QEMU

本机 `perf` 安装在 `~/opt/perf-tools`，通过用户目录的 wrapper 加载配套库，未修改系统软件包。
`perf stat -e task-clock:u true` 可用，宿主没有可用的 `cycles:u` 事件。
宿主 `bpftool` 为 v7.8.1/libbpf 1.8，缺少 libcap 支持，拒绝 `feature probe unprivileged`；
`unprivileged_bpf_disabled=1`，未安装 bpftrace。本轮没有验证宿主 BPF 程序加载，客户机 Aya 探针不依赖这些宿主工具。`host.tsv` 的 CPU、RSS、I/O
和 load average 不依赖宿主 PMU。`cargo --list` 确认 `objdump`、`profdata`、`size` 已安装，
固定 Rust 工具链含 `llvm-tools`；它们用于反汇编、profile 数据处理和产物体积分析，不能独立给出客户机热点。
当前未安装 cargo-flamegraph 或 cargo-bloat，内核调用栈采样复用项目已有 qperf 入口。

`tools/qperf/ABI.md` 和 `tools/qperf/src/qemu/ffi.rs::API_VERSION` 要求 Plugin API v7。
官方 QEMU 10.0.2 会拒绝版本不兼容的插件，不能只修改版本数字来规避 ABI 检查；
QEMU 的[插件版本契约](https://qemu.readthedocs.io/en/stable-10.0/devel/tcg-plugins.html)要求绑定和运行时一致。
本机另行构建了 `~/opt/qemu-11.1.1`，只用于 qperf，保留原来的官方模拟器。
源码包 SHA-256 为 `079ffbff8a7111bbc89022107cbabf3bbfd614d5fc9d7cc675991196aca12482`，
构建启用 `--enable-plugins --enable-slirp`，目标为 RV 和 LA system emulation。

通过 `. venuos/profiling-env.sh` 选择 qperf 运行环境；计时脚本仍显式选择 QEMU 10.0.2。
`cargo xtask starry perf --full-stack --kernel-filter --host-perf --host-perf-events task-clock:u`
可同时生成客户机内核栈和宿主用户态 CPU 时间。必须核对采样窗口、非空 folded/SVG、解析符号及实际使用的 ELF；
默认只能解析内核符号，不能把未解析的用户地址当作 Rust 用户程序函数名。
`--kernel-filter` 下的热点占比以选中的内核样本为分母，不能当作整个 BuildStorm 的 CPU 时间占比。
两架构短负载验证已得到非空 `stack.workload.folded`、`flamegraph.workload.svg` 和宿主 `qemu.perf.csv`，
RV 窗口选中 15 个样本、LA 为 3 个，两者均有多层栈，窗口没有超时截断；数据保存在 `logs/qperf-smoke/perf/<arch>/latest/`，不能用这类短窗口推断 BuildStorm 热点。
`qemu.perf.csv` 覆盖整个 QEMU 进程，窗口过滤只作用于 qperf 样本；宿主总 CPU 时间不能冒充负载窗口内的 CPU 时间。

### 2.2 客户机 eBPF

现有 `apps/starry/ebpf/profile` 是自行生成六秒系统调用负载的演示。新工具保存在
`probes/syscalls/`，复用相同 Aya 提交的构建方式，但作为独立工作区，不复制内核，也不使用源文件注入。
`build.sh` 强制静态 musl 链接，避免官方 Debian 镜像缺少 musl interpreter。

本地系统 C 回归还需要 QEMU user-mode 工具执行 Alpine 自带的 binutils。本机在用户目录安装了发行版
`qemu-user` 10.2.1，并为 RV/LA 建立 `~/.local/bin/qemu-<arch>` 链接；它不参与 system emulation 计时。

根工作区的 `xtask clippy --package` 只接受根工作区成员，应用运行入口只发现 `apps/starry/` 和
`benchmarks/starry/`。独立 BPF 工作区没有相应包选择入口，因此 `build.sh` 仅为这组用户态/BPF 特殊目标
调用 Cargo；内核验证、客户机启动和系统回归继续使用 `cargo xtask`。

工具使用固定 Aya revision 和锁文件，`host-tools/bpf-linker` 从当前 Rust 工具链选择真正的 LLVM ELF 库，
避开 rustup 的同名 linker script。它不修改 Rust 工具链；生成的 LLVM 搜索链接仅放在用户缓存中。
若未安装 linker，先执行 `cargo install bpf-linker --version 0.10.3 --locked`；目标 musl 工具链与 Rust targets 沿用 `ENVIRONMENT.md`。

## 3. 观测范围

`venuos-profile` 在开始工作负载前附着，完成后关闭 gate、卸载程序，再读取汇总。没有 tracepoint 事件、
工作负载非零退出、关联表失败或自检计数不符都会返回失败，不输出成功标记。

### 3.1 计数与时延

`COUNTERS` 是每个系统调用一个槽位的 per-CPU array，四列分别为入口次数、抽样完成次数、
抽样累计纳秒和抽样最大纳秒。更新通过 map helper 的锁完成，不依赖解释器尚不支持的 XADD 指令。
只有时延样本使用按任务标识关联的 `PENDING` HashMap，失败次数通过 `LOST` 明确报告。

修复后的时延从 `raw_syscalls:sys_enter` 到 `raw_syscalls:sys_exit`。出口在系统调用分发完成后、ptrace 出口
stop 与信号/重启处理前发布，直接提供有符号 id/ret；不读取架构返回寄存器或 Rust Result 的内存布局。
终止线程不发布正常出口；`syscall_terminated()` 订阅既有 `sched:sched_process_exit`，清理当前线程
遗留样本并单独累计 `TERMINATED`，不计入有效时延完成。旧 kretprobe 方案的失败见第 3.7 节。
时延包括阻塞等待；多线程累计值可能超过墙钟，抽样最大值也不是全部请求的最大值或分位数。

默认按每个 CPU、每种系统调用的入口次数每 1024 次采一个时延；入口次数始终全量计数。
工具观察隔离客户机中的所有用户任务，排除 loader 主线程，未实现任意 PID namespace 内的进程树过滤。
32 线程验证证明固定返回实例池不适合这一阻塞路径，因此系统调用时延已迁移到正式出口事件；不扩大到 BTF、CO-RE、BCC 或跨架构 JIT。
完整 BuildStorm 下的探针开销是否小于 5% **尚待独立测量**，不能用小负载自检代替该预算证明。

### 3.2 实际命令

无参数运行会启动 32 个固定 affinity 的线程，通过屏障制造阻塞并发，每个执行 1000 次 getpgid，
交替验证正常与 ESRCH 返回，严格检查总数 32000，并从未使用参数核对真实 TGID/TID 与 helper 14。
全部时延采样还必须得到 32000 个有效完成对，并核对事件里的有符号返回字段。三字节 per-CPU map 继续检查
非八字节宽度的用户态布局。逐次采样自检还要求 32 个终止样本；结束后要求 PENDING 为空。
覆盖前一个未完成样本、id 不符或返回值不符都拒绝通过。

```sh
venuos/probes/syscalls/build.sh riscv64
venuos/probes/syscalls/check.sh riscv64
venuos/probes/syscalls/check.sh loongarch64
# 客户机中包裹真正负载：
/venuos-profile --latency --sample-every 1024 -- /bin/sh /glibc/buildstorm_testcode.sh
```

`profile-official.sh <arch> --smoke` 在官方镜像副本上验证静态探针；省略 `--smoke` 则运行完整官方负载。
官方盘带有 `needs_recovery`，脚本先对副本执行 `e2fsck -fy`，回放日志后才用 debugfs 注入新 inode；
否则客户机挂载时的日志恢复会覆盖离线注入的文件。`fsck.log` 记录恢复过程，输入哈希同时覆盖官方原盘和准备后的副本。
该脚本固定官方 QEMU、8/12 核和 8 GiB，并把输出标为 profiling，不能计入第 1 节的三轮数据。
正式 profiling 应等六轮基线结束后再执行，不能与正式优化计时轮次并行。
单独测量探针开销的控制轮与探针轮按相同并发配置分组执行。


### 3.3 完整负载采样

`venuos/scripts/buildstorm-profile.py` 在计时筛查结束后建立独立输入：通过 `cargo xtask starry build`
构建内核，构建静态探针，对官方镜像副本恢复日志并注入探针，再冻结内核、磁盘、源码差异和哈希。
`prepare` 的同一输出供各个 `run` 模式复用，避免用旧内核计时与新内核探针直接计算开销。
`prepare_symbols()` 只用本次 ELF 生成的 AXBT/AXKS 打包符号 initramfs，不沿用之前测试残留的归档。
RV 使用 `-initrd`；LA 通过既有 UEFI fallback 从 `EFI/BOOT/initramfs.cpio` 加载，必须与 EFI 文件一起冻结。
先用 `smoke` 模式验证实际 `/proc/kallsyms` 非空、出口事件附着和真实子命令，再开始长负载。

`control` 不附着探针；`count` 全量计数；`latency` 额外按 1024 次入口抽样时延；`qperf` 使用 QEMU 11.1.1
和现有插件、分析器，采样频率默认 19 Hz。前三种使用官方 QEMU 10.0.2；qperf 的绝对耗时不与它们比较。
各模式仍执行原版 `/glibc/buildstorm_testcode.sh`，探针模式还必须输出 lost=0 的完成标记才算成功。

项目 `starry perf` 入口尚不接受竞赛侧外部构建配置与冻结 ELF，因此这里复用项目构建、竞赛启动器和
qperf 插件/分析器，不改上游默认配置或复制内核。qperf 只采集 ELF 的高半区代码范围，排除可能与用户地址
重合的物理启动别名；分析前检查串口 `__someboot_main` 入口与 ELF 全局符号一致，地址模型不符时拒绝报告。

编译采样窗口取原版脚本的 `BUILDSTORM_BEGIN` 与 `BUILDSTORM_COMPILE`，按插件安装日志校准近似原点，
并从两端各裁掉一秒。串口接收时刻不是精确的采样器时钟，窗口边界不用于分析单个短调用。
`leaf-hotspots.tsv` 按最深函数汇总，避免把必经的根调用者当作具体瓶颈；占比仍以内核样本为分母。
完整负载采样批次为 `logs/profiling-20261117-210219/`：两架构各在独立节点并行，按
smoke、control、count、qperf、latency 顺序执行，每组等两架构结束才进入下一组。
`status.json` 保存阶段与已完成结果，各模式自己的目录保存输入、实际绑核、原始串口和判定。
之前的 `profiling-20261117-205441` 在启动检查发现 LA 缺少符号归档后已中止，不作为开销控制轮。
修正后 RV/LA 的冻结启动包均已通过真实 smoke，返回探针解析成功，分别汇总 35/33 种系统调用，lost=0；
两架构 control/count 均已完成；qperf 双架构超时，latency 仅 RV 完成编译，详细判定见第 3.7 节。
符号归档回归覆盖新 map 内容、过期归档替换与 EFI 副本一致性，
删除打包步骤时测试会失败；该项与原有五项脚本回归均通过。

完成后 `summarize-buildstorm-profile.py` 再核对 control/count/latency 的内核、镜像、QEMU、内存和实际 CPU
放置完全一致，输出 `observer-cost.tsv`、`analysis.json` 及各探针轮的 `syscalls.tsv`。
探针开销先按单轮相对控制轮增加不超过 5% 筛查，负差值可能来自波动；不满足时不能宣称达到 M3 开销预算。
调用次数和抽样时延分别来自真实 map 汇总，未采到完成对的调用保留空均值，不能按零时延排序。
完整负载数据仍在采集中，热点排序和优化收益尚未得出。

### 3.4 LoongArch 控制轮初析

`logs/profiling-20261117-210219/control/la64/` 已完成无探针控制轮，`result.json` 与官方
`judge.txt` 均确认成功，脚本分为 180/180；文档分未由脚本评审。内核冻结文件哈希已逐项校验，
该轮与 prepared 输入一致，12 个 vCPU 分别绑定 CPU 90、92、…、112，辅助线程使用 114、116。
eBPF 计数、qperf 和时延轮尚未完成，因此本节只讨论控制轮资源分布，不给出内核函数热点排名。

`analysis-la64/control.json` 与 `control-60s.tsv` 从原始 `host.tsv` 汇总编译窗口。
CPU 按相邻采样间隔加权，边界交叉间隔按时间比例分摊；串口标记的宿主接收窗口为 1441.97 s，
实际采样覆盖 1441.34 s，不能用这个近似窗口替换官方客户机计时。

| 指标 | 本轮结果 | 解释 |
| --- | --- | --- |
| 官方编译时间 | 1438.59 s | 约 23 分 59 秒 |
| QEMU 总运行墙钟 | 1566.77 s | 含启动、准备和收尾 |
| 编译窗口平均宿主 CPU | 389.05% | 约 3.89 个逻辑 CPU，含模拟器辅助线程，不等于客户机有效执行核数 |
| CPU 低于 2 / 4 个的时间比例 | 25.86% / 49.85% | 以采样覆盖的墙钟为分母 |
| CPU 达到 6 个以上的时间比例 | 15.17% | 并行度随阶段变化 |
| QEMU 峰值 RSS | 2.75 GiB | 宿主驻留集，不是客户机已用内存 |
| 编译窗口宿主物理 I/O 增量 | 读 0 MiB、写约 475.12 MiB | `/proc/<qemu-pid>/io` 记账；不含页缓存命中的读取，也不是客户机块请求总量 |

第 120–300 秒平均约使用 1.16 个宿主 CPU，后段第 900–1380 秒约为 5.67 个。
下一步先结合 qperf 区分这两类阶段的内核调用栈，再用探针计数和抽样时延验证候选路径。
当前证据支持调查并行度不足，不能区分 Cargo 依赖链、编译器串行工作、客户机锁等待、I/O 等原因；
也不能仅凭宿主物理读为零排除客户机文件系统、页缓存或块设备开销。

本轮相对原串行中位数 1425.24 s 增加 0.94%，相对前一轮并行 1407.09 s 增加 2.24%。
本轮已换用修正后的内核、恢复日志并注入探针的磁盘副本及新符号归档，故这两个差值只作描述，
不能作为新并行退化或内核修复开销的证据。eBPF 开销必须等待同批次、同输入的 count/latency 对照。

### 3.5 两架构对照与迭代选择

同批次 RV 控制轮也已完成，官方编译成功，脚本分为 136.6/180。
`analysis-control/comparison.json` 保存两架构按编译窗口加权的资源汇总，`cpu-deciles.tsv`
将各自窗口等分十段以比较阶段变化；`control-analysis.py` 可从原始日志重算，
`sources.sha256.json` 记录分析输入。两架构各自冻结内核的文件哈希和 prepared 输入均已核对。

| 指标 | RV64 | LA64 |
| --- | --- | --- |
| 官方编译时间 | 2200.75 s | 1438.59 s |
| 总运行墙钟 | 2404.14 s | 1566.77 s |
| 编译窗口平均宿主 CPU 核数 | 3.47 | 3.89 |
| 低于 4 个宿主 CPU 的时间比例 | 62.16% | 49.85% |
| QEMU 峰值 RSS | 3.16 GiB | 2.75 GiB |
| 宿主物理写入增量 | 473.16 MiB | 475.12 MiB |

两者均表现为前段并行度较低、后段升高，十段平均 CPU 曲线的 Pearson 相关系数为 0.913。
这只描述相对进度上的趋势，不表示两架构每个时间段在编译同一个包，也不是统计等价检验。
计时窗口内日志共有 126 个相同包名，包名并集为 139；差异包含 RV 的 SBI/PLIC 与 LA 的 UEFI
依赖，不能把相同包名当作机器代码或执行路径一致的证明。完整负载函数热点仍待 qperf 与 eBPF 数据验证。

根据相近的宏观变化模式，后续以 LA 做共享性能路径的快速筛选；本轮编译耗时比 RV 少 34.63%，
每次约节省 12 分 42 秒。已经开始的双架构 count/qperf/latency 批次继续完成，保留最初的跨架构证据。
候选优化先在 LA 验证正确性与收益，保留的改动再验证 RV；体系结构特异改动直接验证受影响目标。
正式收益仍要求两架构各自以相同输入、绑核、并发配置做优化前后三轮，不能用 LA 的结果替代 RV。
后续若单跑 LA，先建立相同单跑方式的控制数据，避免与本批次的并行控制轮混算收益。

### 3.6 计数轮结果

两架构 count 已完成，官方负载成功，均报告 89 种系统调用、`lost=0`。分析文件位于同批次
`analysis-count/`，包括 `comparison.json` 和两份 syscall 表。已核对 control/count 的内核、
磁盘、QEMU、内存与实际 CPU 放置一致；入口计数覆盖整个被包裹脚本，包含未计时的准备阶段。

| 指标 | RV64 | LA64 |
| --- | --- | --- |
| 控制轮时间 | 2200.75 s | 1438.59 s |
| 计数轮时间 | 2157.77 s | 1440.32 s |
| 相对控制轮变化 | −1.95% | +0.12% |
| 全脚本 syscall 入口总数 | 944760 | 610598 |
| `mprotect` 入口数 | 397426 | 7075 |
| `madvise` 入口数 | 1490 | 38943 |
| `statx` 入口数 | 80309 | 92043 |

调用编号按固定依赖 `syscalls 0.8.1` 的 RV/LA 架构表核对：226 为 `mprotect`、233 为 `madvise`、
291 为 `statx`。两架构宏观 CPU 变化相似，但调用分布有显著差异，因此 LA 优先只适合筛选共有热点；
如果后续证据指向 RV 特有的高频路径，应直接以 RV 建立实验。调用次数不能单独证明耗时热点。

本轮没有观察到明显计数开销，但负差值不能解释为加速，也不足以证明稳定满足 5% 预算。
首次备份压缩和上传发生在 count 期间，CPU 与测试核分离，内存和存储仍共享，记录见
`backup-activity.json`。严格评估开销时应匹配宿主活动；qperf 与时延轮尚未结束，当前不报告最终热点排名。

### 3.7 本批次结束状态

截至 2026-11-18 08:09，本批次全部进程已结束，整体未通过。两架构 qperf 都在 10800 秒上限处超时，
各保留约 20.5 万样本，插件报告 dropped/sample_failures 为零；没有完整负载完成标记，不能当作完整窗口。
宿主短采样中 LA 的 qperf 回调占用户态样本 85.79%，见 `qperf-overhead-diagnosis/`；后续需减少回调或
采用短窗口，不能只降低保存样本频率后就假设开销降低。

失败续跑监督已独立执行 latency，RV 完成编译，耗时 2326.74 s，相对控制轮增加约 5.72%，
超过单轮 5% 筛查预算；LA 在约 26 秒客户机运行时间处发生 MemoryAccessAddressError，
故障指令地址为 `0xffffffff80426fe4`，首个回溯符号为 `PiMutexAlgorithm::spin_on_owner`。
后续 cpu-local panic 属于错误处理期间的连锁现象，不能替代首个异常作为根因；当前尚未确定根因。

RV 的 `lost=0` 不表示完整采集：全日志有 798021 条 `No free KretprobeInstance` 警告，
942180 次 syscall 入口只得到 195 个抽样完成，LA 在异常前也有 154 条实例池耗尽警告。
loader 的 LOST map 未统计运行时在执行 BPF 之前拒绝的返回探针，因此本批时延分布不可用，
不得按表中的累计时延给候选优化排序。下一步需调查返回探针实例的分配、复用与任务阻塞/退出生命周期，
补齐外层丢失判定后再进行短负载与完整负载验证。

原始日志与结束判定保存在原批次目录，汇总见 `analysis-final/status.json`。
控制轮和 count 的完成证据仍保留；本批不能宣称达到 M3 的完整热点与无丢失目标。

### 3.8 修复后开销检查

返回探针与解释器修复见 [KRETPROBE-REPAIR.md](KRETPROBE-REPAIR.md)。两架构的 32 线程自检已分别
取得 32000 个正常/ESRCH 完成对、32 个终止样本、空 PENDING 与 lost=0。完整官方负载另行验证；
原批次失败数据保持原判定，不与修复后数据拼接。

`logs/runtime-repair-20261118/runtime-analysis.json` 记录 LA 完整负载验证：官方脚本 180/180，
编译 1456.72 s，601781 次入口、465 个有效时延样本，lost=0、实例耗尽与 panic 均为零。
该轮探针早于显式终止清理，保留其哈希与范围说明；最终探针的完整 control/latency 配对另放
`logs/observer-cost-20261118/`，不把本轮和旧控制轮的差值解释为开销。

`qperf-cost.py` 复用冻结输入和既有运行器，固定 QEMU 11.1.1，依次执行控制、FP 19 Hz、FP 1 Hz、
leaf 19 Hz、控制。五组都执行相同的逐次 BPF 采样自检，因此仅筛查额外 QEMU 插件的成本；
`wall_s` 包括启动和 32 线程工作量，不能解释为 BuildStorm 编译开销，也不能用于证明 5% 预算。
前后控制组用于展示漂移，插件比例按两个控制值形成范围；超时、样本丢失或自检失败直接判失败。

2026-11-18 的 LA 单轮筛查已完成，`logs/observer-cost-20261118/qperf-cost-analysis.json` 核对五组的
QEMU、内核、镜像、12 核/8 GiB 与实际 vCPU/辅助线程绑核一致；每组均完成 32000 个时延对与 32 个终止样本。
插件组的 dropped/sample_failures 均为零，结果只适用于这一短负载。

| 组别 | 墙钟秒数 | 保存样本 | 相对两次控制的耗时倍数 |
| --- | --- | --- | --- |
| 控制，前 | 7.98 | 无插件 | 参照 |
| FP 19 Hz | 58.94 | 1033 | 7.39–7.53 |
| FP 1 Hz | 59.11 | 55 | 7.41–7.55 |
| leaf 19 Hz | 60.09 | 1054 | 7.53–7.67 |
| 控制，后 | 7.83 | 无插件 | 参照 |

降低保存频率和关闭 FP 回溯均未在本次筛查中明显改善耗时。结合第 3.7 节的宿主采样，以及
`qperf::qemu::on_execute()` 每个被选 TB 都进入 `Profiler::sample()`、读取时钟并尝试共享锁的路径，
当前应先降低执行回调本身的频度，再重新测量；不能把 1 Hz 当成低开销模式，也不从此表外推编译开销百分比。

```sh
python3 venuos/scripts/qperf-cost.py --arch la64 \
  --prepared venuos/logs/<batch>/prepared --output venuos/logs/<batch>/qperf-cost
```

eBPF 的完整负载成本仍通过 `buildstorm-profile.py` 的 control/latency 单独测量，固定官方 QEMU 10.0.2、
最终修复的内核与探针、磁盘及绑核配置。一次配对仅作筛查；若要报告稳定优化收益，仍需三轮取中位数。

### 3.9 完整负载对照结果

`logs/observer-cost-20261118/` 的后台任务于 2026-11-18 10:16 完成，控制轮和最终版时延探针轮均通过。
`analysis-final/compare.py` 从原始日志重算 `comparison.json`、`latency-syscalls.tsv` 和输入摘要，
核对两轮内核、QEMU、镜像的实际 SHA-256 与冻结记录一致，且使用相同的 12 核、8 GiB、NUMA 节点及
实际 vCPU/辅助线程绑核。两轮均为单独运行的 LA，未与旧的双架构并行控制轮混算。

| 指标 | 控制轮 | 时延探针轮 | 变化 |
| --- | --- | --- | --- |
| 官方编译时间 | 1388.84 s | 1452.93 s | +64.09 s，+4.61% |
| 总墙钟，含启动与准备 | 1517.00 s | 1588.18 s | +4.69% |
| 编译窗口平均宿主 CPU 核数 | 3.93 | 3.97 | 描述性指标，含 QEMU 辅助线程 |
| 官方脚本检查 | 180/180 | 180/180 | 均通过 |

本轮时延探针报告 89 种 syscall、601668 次入口、468 个有效时延样本，`lost=0`、`PENDING` 为空，
没有返回实例耗尽或 panic。`terminated_samples=0` 表示本轮没有被抽中的终止调用，不能解释为没有线程退出；
终止清理已有双架构逐次采样自检证明。入口和时延汇总覆盖整个被包裹脚本，包含未计时的准备阶段，
低频调用因逐 CPU、逐 syscall 的 1/1024 采样可能没有时延样本。

syscall 98 的 futex 样本累计约 94.51 s，占全部抽样累计时延约 99.87%，最大单次约 65.49 s。
这些值包含任务阻塞等待，不能认定 futex 是 CPU 热点，也不能用抽样累计值还原整个工作负载的耗时分解。
后续 CPU 热点分析仍需先降低 qperf 执行回调开销。

单次配对观察到的 4.61% 低于 5% 筛查线，但裕量小，尚不能保证稳定满足预算；尚未完成三轮中位数或
本批次的 RV 完整负载重跑。备份任务使用其他 CPU，内存和存储仍共享，这项限制随原始记录保留。

## 4. 内核修复与证据

本轮修复观测基础设施，使后续数据能够被解释；尚未根据热点修改页缓存、调度器或块设备性能路径。
每项修复沿用已有状态所有者，不创建新的 PID 注册表或 map 副本。

### 4.1 生命周期与布局

`OwnedEbpfVm::execute_program` 的 `PreemptIrqSaveGuard` 覆盖解释器和 JIT 调用，保证 per-CPU map
指针使用期间不迁移 CPU、不中断重入，并在返回或错误时恢复入口 IRQ 状态。确定性 axtest 在修前读到 IRQ 开启，
断言 `0 != 1` 失败；修后最终 RV 246 项、LA 247 项内核测试通过，包含 CPU helper 注册回归。

`ebpf::map::lookup_user_value` 在同一次 fd 引用下收集 per-CPU array 的全部 CPU 槽位，
每个槽位按 `round_up(value_size, 8)` 对齐。锁内只复制内核数据，释放 map 锁后才写用户地址，padding 清零。
越界数组键在适配层返回 Linux 的 `ENOENT`，不会沿用底层 map 的 `EINVAL`。
普通 map 保持单个值布局。此次没有补齐 per-CPU hash 或用户态向 per-CPU array 写全部槽位的接口。

`helper_functions()` 补注册 helper 8。helper 14 改用 `UserTaskIrqView::pid_tgid` 的不可变 IRQ 身份快照，
不再依赖退出时已撤销的 PID 角色，也不在 IRQ 路径取得任务注册表强引用。无用户任务的观察点使用项目已有的零身份约定。
Linux helper 对正常任务使用 root namespace 的 `tgid/pid`，参见固定版本的
[helpers.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/bpf/helpers.c)。

### 4.2 系统调用兼容性对照

对照仅覆盖本次改变的读出布局和用户任务 helper 行为。既有权限、BTF、其他 map 类型及 PID namespace 全矩阵
不在这份结论的覆盖范围内；运行证据与尚未覆盖的行为分别记录在表中。

| 系统调用/编号 | Linux 基准与稳定链接 | Linux 可观察语义 | StarryOS 入口与调用链 | 实现结论 | 测试与证据 |
| --- | --- | --- | --- | --- | --- |
| `bpf`：RV/LA 280，`MAP_LOOKUP_ELEM`、per-CPU array、创建 flags=0 | Linux v6.12.116 [syscall.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/bpf/syscall.c)、[arraymap.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/bpf/arraymap.c) | 所有 possible CPU 槽位，8 字节对齐，越界键 ENOENT，坏输出 EFAULT，查询 BPF_F_LOCK 返回 EINVAL | `sys_bpf` → `handle_map_lookup` → `lookup_user_value` → `UnifiedMap`/`PerCpuVariantsImpl`；map 锁内收集、锁外复制给用户 | 正确 | 旧实现实际只读出 1000/8000；越界键回归曾返回 EINVAL 而失败；修后 RV/LA 独立 C 回归均被选中并执行，运行器报告 `STARRY_SYSTEM_TEST_PASSED: /usr/bin/starry-test-suit/bpf-percpu-read` |
| `bpf`：RV/LA 280，已附着程序中的 helper 8 | Linux v6.12.116 [helpers.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/bpf/helpers.c) | 当前逻辑 CPU，执行期间不得迁移 | `sys_bpf(PROG_LOAD)` → tracepoint/kprobe 回调 → `OwnedEbpfVm` → helper 表 → HAL CPU id；VM guard 固定 CPU | 正确 | 旧实现缺少 helper；RV/LA 官方镜像八个固定 CPU 槽位检查均通过，程序返回的 CPU id 与 affinity 一致 |
| `bpf`：RV/LA 280，helper 14、初始 PID namespace 的用户任务 | Linux v6.12.116 [helpers.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/bpf/helpers.c) | root namespace 的 TGID/TID 在任务退出阶段仍可读 | `sys_bpf(PROG_LOAD)` → tracepoint/kretprobe 回调 → `OwnedEbpfVm` → `bpf_get_current_pid_tgid` → `UserTaskIrqView::pid_tgid`；调度扩展持有身份快照 | 正确 | 旧实现在退出返回处 panic；RV/LA 官方镜像逐次核对 8000 个真实 TGID/TID、8000 对 getpgid 及 8 对 exit 入口/完成，lost=0 |


### 4.3 验证记录

2026-11-17 最终验证已通过。原始日志保存在 `logs/probe-validation-20261117/`，
包含修前 IRQ 断言失败、只读出单 CPU、未知 CPU helper 和退出阶段 panic 的记录，以及修后结果。
两架构官方镜像的输入哈希、准备后的镜像哈希、内核 SHA-256、源码差异和完整串口记录另在
`logs/official-profile-riscv64-pSDNmC/`、`logs/official-profile-loongarch64-IsKRG3/`。

验证通过项目入口执行，独立工作区使用第 2.2 节说明的例外：

| 检查 | 最终结果 |
| --- | --- |
| `cargo xtask clippy --package starry-kernel` | 72/72 个目标与功能组合通过 |
| `venuos/probes/syscalls/build.sh <arch> clippy` | RV/LA 用户态和 BPF 字节码均通过 |
| `cargo xtask starry test qemu --arch <arch> -c qemu/system/bpf-percpu-read` | RV/LA 均通过，确认子用例被选中并真实执行 |
| `venuos/probes/syscalls/profile-official.sh <arch> --smoke` | RV/LA 均通过，8000 次身份核对、8000 对 getpgid、8 对 exit，且实际子命令成功与失败路径均验证 |
| `cargo xtask ktest qemu -p starry-kernel --arch <arch>` | RV 246/246、LA 247/247 |
| 根工作区及探针格式检查、定向 Rustfmt、`venuos/scripts/check-ci.sh`、差异检查 | 通过 |

`venuos/scripts/ci-starry.sh` 已接入 C 回归、内核 axtest，以及独立探针的格式、Clippy 和真实 QEMU 检查，
便于后续改动持续验证上述行为；本次尚未执行更新后脚本的远端 Actions 运行。
本节全部为功能和工具验证，完整 BuildStorm 的三轮中位数及探针开销不在这些通过结果之中。

## 5. 设计边界

观测需求是定位官方编译负载的系统调用次数、抽样阻塞时间和内核调用栈。只修复演示负载不能包裹真实 Cargo 子进程，
只使用宿主 perf 不能区分客户机函数；复用 tracepoint 与 Aya map，并补上正式 syscall 出口事件满足当前需求，
无需新增 syscall、独立身份注册表或跨架构返回寄存器解释器。旧设计复用 kretprobe 的限制已由完整负载揭示，见第 3.7 节。

### 5.1 所有权与风险

本改动涉及 IRQ、用户内存和任务退出，按高风险处理，合入前需要领域审查。map 的权威状态仍由 `UnifiedMap`
拥有；用户读取在同一次 fd 引用下收集副本，map 锁不跨用户复制。任务身份来自调度扩展已有的不可变快照，
其寿命覆盖当前任务的探针执行。`OwnedEbpfVm` 的 RAII guard 保证执行结束或解释器报错后恢复 IRQ 状态，
不改变注册表的回调发布协议。程序必须保持有界执行，关中断执行的持续时间和全量入口计数开销需要在真实负载中测量。

loader 先加载出口事件、再加载入口事件，最后打开 gate；结束时关 gate、卸载程序、检查未配对样本并汇总 map。
子命令失败仍会关闭 gate 并卸载；其他错误依靠 Aya 对象析构释放链接和 fd。
计时与 profiling 使用独立镜像副本，失败可以保留日志重跑，不修改官方原始镜像。

### 5.2 兼容与回滚

此次不改变持久格式、已有命令参数或公共软件包依赖。per-CPU array 读出恢复 Linux 的多槽位布局，
依赖旧错误布局的用户缓冲区必须改为按 possible CPU 数分配；Aya 已按该 ABI 分配。
普通 map 继续读出一个值。未知 flags、其他 map 类型及用户态批量更新不据此声明完整兼容。

工具可以通过删除独立 `venuos/probes/syscalls/` 工作区停用；内核修复应作为独立小提交审查并保留回归。
回滚时卸载探针并重启旧内核即可，不存在磁盘迁移；旧内核不能继续使用依赖全部 CPU 槽位和退出身份的观测工具。
热点调优必须在六轮基线和独立 profiling 数据齐备后逐项实施，每项使用同环境中位数比较。

## 6. 无盘服务器备份

本机本地存储不作为持久副本。代码推送到 `perf/observability-20261117`，运行证据由
`scripts/backup-performance.py` 推送到同一私有仓库的独立 `backup/performance-20261117` 分支。
备份使用独立 Git 目录，不操作开发工作区的暂存区。日常同步只追加提交，推送后核对远端分支 SHA。
2026-11-20 按清理要求移除可重建启动资产的历史载荷，旧提交与清理后提交的映射保存在数据分支
`history-rewrite-map.tsv`。此前归档回执中的旧备份提交可通过该表定位，源码提交不受影响。

### 6.1 数据范围

`snapshot()` 保存原始日志、资源采样、判定、分析表、清单、源码差异、验证日志和后台监督脚本。
符号表、原始二进制采样、源码快照、探针二进制及超过 16 MiB 的文本日志按原始 SHA-256 去重，
gzip 后拆成不超过 40 MiB 的文件。`inventory.json` 保存原路径、字节数、摘要及分块顺序。
`excluded_asset_reason()` 按用途区分启动资产与采样，保留 `qperf.bin`、`events.gz` 和
`source-untracked.tar.bin`，排除内核 `starryos`/`starryos.bin`、EFI、initramfs 和固件。
排除项的路径、字节数与摘要记入 `excluded_rebuildable_assets`。运行中文件按读取时长度保存前缀，
各文件并非同一时刻的原子快照；只认已完成轮次的最终判定，不能将中途快照算作完成数据。

原始及准备后的磁盘镜像、压缩磁盘镜像和 qcow2 覆盖盘不上传，排除项显式记入清单。
备份不重新读取大磁盘计算哈希，避免干扰计时轮的缓存状态。原盘来源、校验值见已有环境文档和测量 manifest；
准备盘用对应代码提交的 `buildstorm-profile.py prepare` 重建。重新 fsck、注入后文件系统元数据未必逐字节相同，
需重新冻结控制轮。本备份保存测量证据、原始地址符号表和恢复依据，启动文件由源码与镜像源恢复。
`prune_payloads()` 从当前快照移除无引用分块，之前的有效测量版本继续保存在清理后的 Git 历史。
缓存命中还要求当前快照中的分块实际存在。源文件删除后按原时间戳恢复时，会重新生成已清理分块，
避免清单引用缺失载荷；该过程由真实本地 Git 远端的删除、恢复回归覆盖。

### 6.2 手动备份与恢复

2026-11-20 起采用手动单次备份，原先每五分钟运行的常驻进程已停止。
完成一批测试、形成需要保留的分析结果或迁移机器前，主动执行一次备份命令。
`main()` 的 `--interval` 默认为 0，每次执行 `snapshot()` 保存一份快照、推送并核对远端 SHA 后退出。
在仓库根目录运行：

```sh
python3 venuos/scripts/backup-performance.py \
  --repository /home/wzy/venuos-performance-backup
```

独立仓库的 `.git/upload-status.json` 仅在推送并核对远端 SHA 后记为 `uploaded`。
失败会记录原因并以非零状态退出，修复后手动重试。手动备份之间的数据仅保存在本机，需在需要保留的节点执行备份。

恢复时单独克隆数据分支，普通日志直接读取；二进制按 `inventory.json` 的 `parts` 顺序拼接、gzip 解压，
核对原始长度及 SHA-256 后写回对应路径。`RESTORE.txt` 在数据分支记录同一规则。
新机器先恢复 SSH 授权、依赖和需要续存的证据，再按上述方式执行单次备份。
脚本发现远端分支已存在时会克隆并续写，不创建替代历史。

内核按 manifest 的 `commit`、`build_config` 和 `build_command` 使用 `cargo xtask starry build` 重建。
存在 `source_worktree.dirty` 时，先恢复该轮的 `source.patch` 与 `source-untracked.tar.bin`。
AXBT/AXKS 原始符号表保留在备份，可直接用于历史地址分析。符号 initramfs 由
`buildstorm-profile.py` 的 `prepare_symbols()` 从对应符号表生成，EFI 来自同次构建的 `starryos.bin`。
固件使用 `cargo xtask ovmf` 获取，现有缓存对应
[edk2-stable202508-r1](https://github.com/rust-osdev/ovmf-prebuilt/releases/tag/edk2-stable202508-r1)，
发布归档 SHA-256 为 `e461e2f0a43092ef9d29996ba0f8c05de097223791c33f5ff61a7e1ea12e6dac`。
官方盘的来源和哈希见 [ENVIRONMENT.md](ENVIRONMENT.md#42-官方评测镜像已就位)，QEMU 源码构建见同文档 4.1 节。
重建的二进制和磁盘不承诺逐字节一致，必须与记录哈希比较；不一致时建立新控制组，不能冒充历史冻结输入。

### 6.3 启动资产历史清理

2026-11-20 的清理保留全部 769 个历史快照，逐版迁移 `inventory.json`，移除可重建启动资产的
117 份不同载荷及最新快照中的 1291 个文件引用。保留的 4523 个历史文件对象在清理后仍可达，
清理时最新快照中保留的 2894 个证据文件、2207 份不同载荷均通过大小和 SHA-256 校验。
独立备份副本的 Git 对象体积由约 2.84 GiB 降到 573.81 MiB。

随后以新规则生成快照，并从 GitHub 重新克隆 `66969a8a69c5b7cd1e9f183b960a9f24b343a16a`。
新克隆的 Git 对象为 533.70 MiB，`git fsck --full --no-reflogs` 通过。
2913 个保留文件的全部存储引用、2222 份不同载荷均通过大小与 SHA-256 校验，
1291 个启动资产及 67 个磁盘文件继续被排除。核验回执为本轮的 `final-remote-verification.json`。

157 份内核清单对应的 24 个源码提交都在开发分支历史中。两份脏工作区构建的补丁已验证摘要，
其中一份包含的 6 个未跟踪源码文件也与归档内容逐项匹配。固件发布归档已实际重新下载，
其中的 LoongArch `code.fd` 和 `vars.fd` 与现有缓存逐字节一致。
原始性能采样、符号表、失败记录、源码快照和镜像身份继续保留。

清理过程与校验记录位于 `venuos/logs/backup-cleanup-20261120/`，其中
`prepared-cleanup-report.json` 保存历史与载荷核验结果，`provenance-audit.json` 记录源码恢复依据，
`firmware-download-verification.json` 记录下载及固件哈希。
备份分支根目录的 `history-rewrite-map.tsv` 提供旧、新提交对应关系。
已经克隆旧备份分支的机器应重新克隆数据分支，避免继续引用和推回已删除载荷的旧历史。


## 7. 定向联合观测

本轮新增的 CPU 栈、原始调度时序、futex 对象/errno/调用点与正式编译进程树过滤，入口及数据契约见
[OBSERVABILITY.md](OBSERVABILITY.md)。qperf 默认改为 QEMU 内联筛选，短测总耗时从约 59 s 降到 15.5 s，
仍约为无插件的两倍，见 [QPERF-TUNING.md](QPERF-TUNING.md)。新观察器使用原生调度缓冲与 syscall eBPF 组合，
成本需独立对照；旧 syscall-only 的 4.6% 不能代表新联合模式。

### 7.1 初始数据

`logs/observability-20261118/analysis-la-selftest-final/` 保存一份可还原的联合分析：32 个目标线程、
202 个目标 CPU 样本、78 条 futex 完成记录，调度未知转换及源端/传输丢失均为 0。CPU 和 futex 保存的帧
均在匹配 ELF 中解析；这是受控自检，不是正式 BuildStorm 热点。
官方 QEMU 10.0.2 的独立短测位于 `raw-smoke-la64-2/`，同样零丢失并保存 255,109 条原始事件。

### 7.2 成本边界

联合模式的正式编译成本与热点还需新的运行；采样最多 8 帧，无法区分的栈终点/坏 FP 和深度限制分别报告。
最终代码的功能数据已保存到 `logs/observability-20261118/raw-final-la64/`，自检窗口包含 93,779 条事件、
366 个 CPU 样本及 130 条 futex 完成记录，丢失和调度未知转换均为 0。
`logs/observability-20261118/formal-cost-la64/` 已于 2026-11-18 18:11 启动串行 control/observe 单轮对照；
输入、计时边界与完成判定见 [OBSERVABILITY.md](OBSERVABILITY.md#62-尚未证明的内容)，
该批次已结束：控制轮 1489.31 s，联合轮发生源队列及容量丢失，官方结果失败。
回收数据、计时口径和诊断线索见 [正式编译回收结果](OBSERVABILITY.md#7-正式编译回收结果)，不作为有效开销对照。
编译包装器只修改准备镜像中的 Cargo 代理，不改官方脚本；官方 elapsed_s 会包含诊断器的启动和导出，
因此不能把该字段直接与计分轮混算。原始事件使用客户机时钟窗口，在分析中排除准备和导出阶段。
