# 共享缓存索引优化

同一 inode 的只读缺页发布采用共享准入，插入、内容更新与脱离索引仍需独占权限。
设计保留单一 `CachedPages` 所有者，执行记录同时保留没有改善整体性能的原型与对照结果。

## 1. 目标与依据

BuildStorm 的编译进程反复访问相同工具链库。每个 inode 的 `CachedFileShared` 是缓存所有者，
本次优化针对其查找、pin 准备和只读 PTE 发布之间的串行交接，以实际等待和完整编译结果验收。

### 1.1 问题

`logs/flamegraph-single-20261122/full-la64/la64-1/timed/stack.folded` 的 32,584 个内核样本中，
17,448 个经过用户缺页处理，2,839 个经过缓存 backing 发布校验，2,553 个经过读 pin 准备。
这些是包含子调用的采样数，不能相加或当作墙钟时间。
既有第 6.60 节锁诊断进一步表明，短窗口中同一个目标库的索引交接空档为 LA64 75.75%、RV64 39.82%。

### 1.2 候选边界

候选保留原有全局 inode 缓存和每文件 `CachedPages`，不增加第二份页面索引。
`pin_read_page_window()`、backing 校验与 PTE 发布、缓存命中复制使用共享访问；
插入、LRU 修改、脏状态修改、截断和回收保持独占访问。共享查找不更新精确 LRU，
已有映射端点继续负责撤销 PTE 与完成 TLB 回执。目标是降低发布等待、缺页准备成本和完整编译耗时；
只有同口径三轮计时与独立 profiling 证明后，才判断瓶颈是否消除以及与 Linux 的差距。

## 2. 同步设计

`CachedPages` 继续保存唯一的缓存成员集合，`CacheIndex` 只管理共享读取与独占修改的准入。
页帧 pin、字节锁、MM 映射槽和 TLB 回执仍由既有对象维护，不复制第二份有效性状态。

### 2.1 状态与所有权

`CacheIndex` 用单个原子字保存独占预约位与读者数，私有 RAII 守卫管理借用。
读者通过 Acquire CAS 取得共享权限；读者 Release 递减，最后一位读者唤醒独占等待者。
写者先取得既有可睡眠 PI mutex，再设置预约位阻止新读者；读者归零后才能取得可变借用。
写者 Release 清零后归还 mutex。等待沿用块运行时的 `BlockNotification`，在 IRQ 安全的单等待者槽内登记后重检，避免丢失唤醒。
不会为等待写者禁用抢占或中断，也不会在自旋锁内复制页面、分配或执行 PTE 发布。
通知能力由 `ax_fs_ng::os::install()` 安装；ArceOS 的 `fs::block::init()` 在解包与挂载前
完成该安装，并发组件测试则显式安装测试运行时。

写者释放预约位的 Release 与后续读者的 Acquire 建立数据发布关系；读者的 Release 递减
与写者观察归零的 Acquire 建立排斥关系，期间的原子读改写保持同一发布序列。
可变引用只在读者归零后创建，所有引用都受借用索引的守卫约束；读守卫不能跨任务移动。
写守卫在等待前取得清理责任，等待阶段发生展开也只清除预约位，保留仍活跃的读者计数。
通知只是重检状态的提示，最后一个读者在槽外唤醒；等待者登记前后都检查计数。

`CachedPages` 仍是成员关系和脏页状态的唯一所有者。pin 的增加在共享索引排斥写者期间完成，
释放仍由页帧原子计数独立完成。脏页计数改为原子仅为允许不可变共享借用，
其写入仍受独占索引保护，不另建发布协议。
可变页守卫与产生它们的迭代器都保留旧 `Cell` 借用的任务约束，不能跨任务移动；这防止先保留
一个条目、再把余下迭代器交给其他任务时并发析构计数。迭代闭包把任务标记传给每个守卫，
避免原子字段意外扩大 guard 或 iterator 的线程能力，计数的 load/store 继续串行执行。

原子字只表示索引访问权限，PI gate 负责把写者串行化。写者预约后先等已有读者归零，
而非持有可变引用等待；因此暂停的读者仍能安全完成，后来的读者则等待写者退出。

```mermaid
stateDiagram-v2
    Shared: WRITER=0
    Draining: WRITER=1, readers>0
    Exclusive: WRITER=1, readers=0
    Shared --> Shared: 读者 Acquire 准入与 Release 退出
    Shared --> Draining: 写者预约，已有读者
    Shared --> Exclusive: 写者预约，无读者
    Draining --> Exclusive: 最后读者释放，写者 Acquire 重检
    Exclusive --> Shared: 写者 Release 清除预约
    Draining --> Shared: 等待阶段展开，保留读者计数
```

写者等待前已有清理守卫，所以展开不会把仍活跃的读者误清零。通知槽的登记、重检与唤醒
只驱动状态观察，不代替这条读改写与 Acquire/Release 发布链。

### 2.2 生命周期与替代方案

加锁顺序保持 MM → 缓存索引 → PTE，更新方保持布局锁 → I/O → 缓存索引。
共享发布持有索引直到 PTE 回调结束，不能只靠物理引用或 pin 绕过 EOF、epoch 与成员身份校验。
回调成功、错误或取消都会通过守卫释放共享权限，原有 provider 份额、rmap 登记和 TLB 回滚继续使用既有事务。
布局更新可先设置屏障，但必须取得独占索引才能修改缓存，或在索引外等待 MM 撤销已经发布的映射。

维持现状不能消除读者之间的交接；只扩大 fault-around 窗口仍保留同一个独占索引；
索引分片会引入全表回收的多锁排序及热页集中问题；无锁镜像需要额外失效与引用回收协议。
本候选选择在既有权威索引上提供共享读取。热页字节复制仍由现有每帧字节锁保护，
不会把不同复制者之间的数据竞争转嫁给调用方。

本次不增加读命中的 LRU 写操作，因此内存紧张时的淘汰顺序可能变化；正式编译比较采用
固定 8 GiB，不能替代所有内存压力场景。写者预约阻止新读者加入，但仍须等待已准入读者调度
并退出；写者之间沿用 PI mutex，多个读者的排空不具备单一互斥锁所有者的优先级继承。
这保留睡眠等待和有限持有者释放后的进展，不宣称实时优先级或所有工作负载的延迟界限。

仓库已有 `ax-task::RwSemaphore`，但它的每次读准入仍取得 PI mutex，不能直接消除本次观测到的
读者交接。ext4 私有 `AccessGate` 只管理 inode/命名空间准入，带可失败的等待接口，
每次读准入都取得 IRQ 安全的状态锁，并不保护通用缓存容器。候选复用其等待时登记后重检的原则，
保持缓存索引内部实现，未扩展 ext4 专属能力或另建通用同步软件包。
对上游开放 PR 以 `page_cache`、`with_current_read_backing` 检索均未找到匹配项；
较宽的缓存检索发现 [VFS 所有权重构 #2800](https://github.com/rcore-os/tgoskits/pull/2800)，
涉及路径与文件实体生命周期，尚未作为本分支索引同步实现的替代。

语义对照固定到 Linux v6.12 的 [filemap.c](https://github.com/torvalds/linux/blob/v6.12/mm/filemap.c)
与 [truncate.c](https://github.com/torvalds/linux/blob/v6.12/mm/truncate.c)。Linux 缓存查找、页引用、
EOF 检查和映射撤销是不同边界；本候选只改变 Starry 既有索引的读准入，继续在索引排斥修改的
期间校验 backing 和 EOF，不把保留物理页等同于继续允许发布该页。

## 3. 验证与回退

组件测试检查 `CacheIndex` 的状态顺序和缓存生命周期，内核与直接 ABI 测试检查真实调度和映射。
性能比较另行冻结无诊断二进制，避免把测试通过或采样运行的耗时当成正式性能证据。

### 3.1 正确性

复用缓存生命周期测试验证 backing 身份、EOF、pin 与截断排斥、批量发布拒绝和资源释放；
同步测试控制读者、等待写者与后续读者的交错，检查独占状态和等待进展。
双架构内核测试与直接 mmap、mprotect、munmap、truncate 等系统用例覆盖真实运行时。
本候选新增并发边界，在合入前仍需领域审查；这里的设计与运行证据供审查使用。

### 3.2 性能

使用官方镜像、QEMU 10.0.2、RV64 8 核/LA64 12 核、8 GiB 和既有绑核口径。
计时与采样分开，保留源码、配置、内核及输入身份，三轮报告中位数、范围、内存和失败。
无持久格式或 ABI 迁移；回退源码即可恢复原索引互斥模式。
实际命令、结果及未完成项记录在第 4 节，实验方案本身不作为性能结论。

## 4. 执行记录

`build-freeze.py` 保存源码、配置、ELF 与客户机二进制身份，`run-speed.py` 组织独立磁盘和
物理核配对。锁计量、qperf、被拒收的原型和最终类型约束分别留档，便于核对每条结论对应的版本。

### 4.1 功能验证

本轮主工作区保留未提交修改，验证在临时工作树的可追踪提交上执行，避免 `--since` 漏选未提交的软件包。
只加入相同并发判定的对照为 `7e92dc6f9f9297dacedce7ab15b69eb1008b0490`，
候选为 `65c4551a3c1fa203172d6bdaa53c531521413cf4`。两者运行时差异只涉及八个缓存源文件；
Starry 的新增判定在对照和候选中相同。执行记录位于 [cache-index-20261122](logs/cache-index-20261122/)。

已完成的检查分别证明并发准入、完整缓存生命周期与真实系统调用行为，不能互相替代。

| 检查 | 实际入口 | 结果与证据 |
| --- | --- | --- |
| 旧实现拒收 | `cargo xtask test --since 12165ea` | 并发发布判定按预期失败；[日志](logs/cache-index-20261122/red-std-verified.log) 同时含环境失败，不作为完整旧版本测试结论 |
| 旧内核拒收 | `cargo xtask ktest qemu -p starry-kernel --arch loongarch64 --features venuos-fault-around-batch` | 实际 QEMU 中因 `cache publications serialized independent readers` 失败，[日志](logs/cache-index-20261122/red-ktest-la64-verified.log) |
| 标准库组合 | `cargo xtask test --since 12165ea` | 候选选中 17 包并全部通过；`ax-fs-ng` 四个 profile 均通过，[日志](logs/cache-index-20261122/green-std-final.log) |
| 静态检查 | `cargo xtask clippy --package ax-fs-ng --package starry-kernel` | 95 项通过，[日志](logs/cache-index-20261122/clippy-final.log) |
| LA64 内核 | `cargo xtask ktest qemu -p starry-kernel --arch loongarch64 --features venuos-fault-around-batch,venuos-fault-metrics` | 251/251，[日志](logs/cache-index-20261122/green-ktest-la64.log) |
| RV64 内核 | 同上，`--arch riscv64` | 248/248，[日志](logs/cache-index-20261122/green-ktest-rv64.log) |
| 直接 ABI | `python3 venuos/tests/fault-batch/run.py --arch <la64或rv64> --output <独立目录>` | 两架构外层任务成功，均有 `FAULT_BATCH_PASSED`；[LA64](logs/cache-index-20261122/abi-candidate-la64.log)、[RV64](logs/cache-index-20261122/abi-candidate-rv64.log) |
| Linux 用例对照 | `cc -std=c11 -O2 -Wall -Wextra -Werror .../main.c -o /tmp/venuos-cache-index-host` 后运行 | 相同 C 用例通过，[日志](logs/cache-index-20261122/abi-host.log) |

标准库验证最终显式加入已有的本地 `sfdisk` 及已校验固件缓存，并隔离两个工作树的构建目录。
早期零选中、缺工具、共享产物丢失及内核测试使用不支持的 `Instant` 比较的失败日志保留，
均不计为成功。该轮 Rust 源码与候选快照一致，格式化和接缝校验已执行；
后续可变守卫的任务约束与批次候选另行记录，不能隐去版本差异。

### 4.2 计时口径

`run-speed.py` 复用既有冷缓存配对执行器。两个 Starry 版本均使用
`build-<arch>-qemu-fault-around-batch.toml`，保留既有八页 fault-around、批量发布与
64 KiB VirtIO 请求；这些既有改动的收益不记到本次共享索引名下，普通默认配置未单独计时。
实验采用三对独立物理核和磁盘副本，顺序为
control/candidate、candidate/control、control/candidate。每对末尾再运行同一组物理核与同一磁盘
的 Linux 6.12.116 参考；Linux 启动前同样清除宿主镜像缓存，保持官方 QEMU 10.0.2、virtio 接线和
12/8 vCPU、8 GiB。Linux 的 procfs、sysfs 和 devtmpfs 在正式脚本前准备，初始化不计入编译时间。

这是一组在本机按 NUMA 节点隔离、多个独立实例并行执行的开发比较。Linux 总是在每对最后运行，
次序并未完全平衡；最终同时报告逐轮值、范围和中位数。计时未加载 qperf 或启用 metrics。
隔离绑定 vCPU、模拟器线程和 SMT 兄弟核，宿主内存沿用默认 NUMA 策略，未强制绑内存。
冷缓存断言位于 QEMU 启动前；官方脚本在正式计时前仍执行工具链、minibuild 与任务工具预构建，
计时起点的镜像缓存已被这些步骤预热，不能将其称为整个正式编译从全冷缓存开始。
profiling 使用单独运行，不能将其耗时混入结果。18 轮均完成官方脚本且成功；逐轮耗时、
产物大小、内存、冷缓存与绑核复核见 [timing-audit.json](logs/cache-index-20261122/timing-audit.json)。

首个候选只改变共享索引读取和干净写回扫描。括号内为三轮最小值与最大值，单位均为秒。

| 架构 | 对照中位数 | 共享索引候选中位数 | Linux 中位数 | 候选相对 Linux |
| --- | --- | --- | --- | --- |
| LA64 | 822.06（804.26–822.68） | 799.81（772.26–821.22） | 756.24（746.86–763.39） | 慢 5.76% |
| RV64 | 993.40（990.06–1006.25） | 988.57（985.04–1013.46） | 592.37（589.11–595.13） | 慢 66.88% |

按中位数计算的改善为 LA64 2.71%、RV64 0.49%。两架构的 candidate/control 逆序配对均反向，
变化幅度不足以证明稳定的整体加速；不能把共享读取的功能证明等同于编译性能问题已经解决。
LA64 的同口径结果已较接近 Linux，RV64 仍有显著差距，需要独立锁计量和栈采样继续归因。
这组比较同时保留旧实现和三个 Linux 参考，不使用早期不同绑核条件的 Linux 时间计算差距。

Linux 参考沿用现有 6.12.116 配置：LA64 基页为 16 KiB，RV64 为 4 KiB；Starry 两架构均为
4 KiB。因此 Linux 对照描述这些实际内核配置的性能，不是相同页大小下的实现成本比较。
这个差异不影响同一架构两个 Starry 版本之间的配对。

### 4.3 匹配的锁窗口

计时结束后，分别从两个提交构建启用 `venuos-fault-metrics` 的独立内核，使用相同
`rdif-pcie` 编译进度触发点采集 8 秒窗口。四轮均完成正式编译，外层退出为 0，
窗口内 `fault_failed` 均为 0。按冻结镜像解析设备与 inode，目标均为各架构自己的
`librustc_driver`；完整归一化记录见 [lock-audit.json](logs/cache-index-20261122/lock-audit.json)。

| 架构 | 目标库发布次数，对照/候选 | 平均发布等待，对照/候选 | 全局发布等待 P99，对照/候选 | 平均 MM apply 持有，对照/候选 |
| --- | --- | --- | --- | --- |
| LA64 | 27,988 / 17,561 | 965.03 / 0.90 µs | 1,048,576–2,097,151 / 1,024–2,047 ns | 450.74 / 82.63 µs |
| RV64 | 34,176 / 32,970 | 46.77 / 0.72 µs | 524,288–1,048,575 / 1,024–2,047 ns | 103.74 / 80.57 µs |

目标库每次发布的平均等待分别降低 99.91% 和 98.45%。这是同一编译进度短窗口内的
锁准入证据，不能外推为完整编译提速。不同线程等待可重叠，累计等待不等于墙钟时间。
窗口未指定 PI 目标，因此不使用未绑定的 PI 指标推断交接为零。
发布直方图与逐文件计数完整核对，未归类文件为 0；holder 位置表有容量溢出，
所以不把它作为所有持锁位置的完整排名。未绑定目标的邻页逐条记录也不用于回放结论。

剩余成本并未随索引等待一起消失。LA64 文件缺页准备均值为 950.79 / 1,058.26 µs，
RV64 为 136.39 / 94.95 µs。它们包含准备阶段的调度和 I/O 等开销，不能归因于单个函数；
需要结合独立栈采样定位。LA64 处理缺页的数量与延迟也变化，不能用较低的 MM apply
持有时间单独宣称全部缺页路径加速。

### 4.4 批次锁集合候选

独立工作树的 `3ee6439bf012fea64a7b1c4db2e942f3faa59207` 在
`apply_read_batch()` 中复用一次 `PageTableDomain::lock_ranges(&batch.ranges)`，
替代每个可选叶的 `lock_range()`。既有 structure guard 已覆盖整批，条带仍按升序取得，
IRQ 恢复仍由原守卫逆序释放。该改动减少固定容量游标的重复捕获和复制，不改页面登记、
provider 份额、PTE 前像或失败回滚协议。

候选通过 88 项 Starry Clippy 检查、LA64 251/251 与 RV64 248/248 内核测试，
两架构相同的直接 ABI 用例均有 `FAULT_BATCH_PASSED`。
内核冻结到 `prepared-<arch>-capture`；与共享索引版本的独立配对实验位于
`logs/cache-index-20261122/capture-speed/`。18 轮均完成，冷缓存、物理核、输入与正式产物
通过 [独立审计](logs/cache-index-20261122/capture-speed/timing-audit.json)。括号内为三轮范围。

| 架构 | 保留的共享索引版本 | 批次原型 | 本批 Linux 参考 | 原型相对对照的中位耗时降低 |
| --- | --- | --- | --- | --- |
| LA64 | 798.58（791.22–798.63）s | 793.01（776.06–796.85）s | 706.81（695.22–767.79）s | 0.70% |
| RV64 | 989.94（981.73–992.66）s | 999.53（985.05–1005.98）s | 593.54（591.37–596.75）s | −0.97% |

LA64 三个配对分别降低 0.22%、1.92%、0.70%；RV64 分别为 −1.81%、−1.62%、0.77%。
原型没有证明双架构整体改善，因此不进入主工作区；测试通过不作为保留性能原型的理由。
它的成绩不归入第 4.2 节的共享索引实验，也不把两批独立对照直接拼成一次因果提速。

本批保留版本相对 Linux 的中位耗时差距为 LA64 12.98%、RV64 66.79%。
LA64 的 Linux 参考在两批之间明显波动，不能把第一批的 5.76% 当作稳定差距；
第二批的较快 Linux 结果同样保留。两批共 36 次正式编译都成功，当前只能确认原有索引
交接成本已大幅降低，不能宣称完整编译稳定提速或已经达到 Linux 性能。

### 4.5 完整栈证据

单独使用 QEMU 11.1.1 的 qperf 采集两个 RV64 内核，频率为全局 19 Hz，只保留内核样本。
该运行带采样开销，不用于第 4.2 节的正式耗时。完整、计时和非计时三个区间互为无重叠分区，
严格解码与原始汇总逐条核对，见 [qperf-quality.json](logs/cache-index-20261122/qperf-quality.json)。

| 质量项 | 对照 | 共享索引候选 |
| --- | --- | --- |
| 原始 / 计时段样本 | 37,424 / 34,910 | 34,662 / 32,245 |
| 丢样 / 采样失败 / 坏记录 / 达到深度上限 | 0 / 0 / 0 / 0 | 0 / 0 / 0 / 0 |
| 计时段仅保留叶的样本 | 84 | 108 |

仅有叶的样本仍保留，不能当作已解析的完整调用链。计时边界由串口接收时间近似定位，
比例的分母始终是内核采样数，不是全部用户与内核执行时间。
额外的 `timed-inline` 解析按具体互斥锁类型区分慢路径；
[qperf-audit.json](logs/cache-index-20261122/qperf-audit.json) 保存分类与物理叶的复制调用者。

| 计时段中经过 PI 慢路径的 CPU 样本 | 对照 | 共享索引候选 |
| --- | --- | --- |
| 缓存索引 | 208 | 0 |
| `AddrSpace` 互斥锁 | 1,355 | 1,228 |
| `FilePageIndex` 分片 | 12 | 5 |

这里的零表示本轮未采到，不能解释成所有运行都没有争用；睡眠等待也不能用 CPU 栈完整测量。
结合第 4.3 节的准入计量，可以确认观测负载原有的缓存发布交接已大幅降低，
继续扩大索引分片或改变预读锁缺少当前证据。
剩余 CPU 开销包括上下文抢占保护、缺页 owner 发布及固定容量对象复制。
候选中 `lock_ranges()` 包含 627 个样本，其中 535 个叶名包含 `memcpy`，
支持第 4.4 节减少重复条带游标捕获的实验，不足以预先给出整体提速结论。

### 4.6 跨基页 ABI 复核

固定 4 KiB 的旧夹具在 Linux LA64 的 `mincore` 位图上失败：四个 4 KiB 偏移属于同一个
16 KiB 基页。`main.c` 已改为从 `sysconf(_SC_PAGESIZE)` 取得页长度，并验证其为正数、
二次幂且窗口计算不溢出；跨页内容、部分 EOF 零尾、截断后 SIGBUS 与 COW 的判定没有放宽。
失败日志保留在 `linux-abi-la64-rejected-fixed-page.log`，不视为内核缺陷或成功证据。

新版夹具 SHA-256 为 `1a59f1c1fcb801f74d5d8fb674f6db3a704b178039f20e912075e5539f30a841`。
共享索引与批次候选各自在两架构重新通过同一任务入口，四个 ELF 均与对应的冻结内核逐字节一致。
相同静态二进制在 Linux 6.12.116 的 LA64 16 KiB 与 RV64 4 KiB 内核上直接运行，也均有
`FAULT_BATCH_PASSED` 和 `LINUX_ABI_EXIT=0`，未启用宿主的 clone3 过滤选项。
原始日志、身份与检查结果见 [abi-page-size-receipt.json](logs/cache-index-20261122/abi-page-size-receipt.json)。

### 4.7 最终源码复核

最终验证快照为 `19627dae984b14112641c3e382d094d67c64660c`；根工作区随后提交为
`9bcd2dfb9e4e23a924c9d23199d812da73bc2708`，提交后复测见第 4.8 节。
它相对首次计时版本收紧了可变条目及其迭代器的任务约束，补充共享发布契约说明、可移植基页
夹具和内核测试格式化。`cargo fmt` 未遍历的 `include!` 模块另用固定工具链
`rustfmt --edition 2024 --check` 核对，未引入范围外的格式化改动。

`dirty_accounting_survives_writeback_and_membership_changes` 在原有记账与回收判定中增加编译期
边界检查。只约束单个守卫的 `0d286322f782bff835ca6ddea6397b108cd975d1` 仍允许迭代器跨任务，
四个 `ax-fs-ng` 组合均因该迭代器断言产生 E0283，最外层任务退出 1，
见 [拒收日志](logs/cache-index-20261122/red-task-bound-std.log)。
最终版本由迭代闭包捕获并传递零大小任务标记，保留旧 `Cell` 借用的约束，不依赖概率性竞争复现。

| 最终检查 | 结果与证据 |
| --- | --- |
| `cargo xtask clippy --package ax-fs-ng --jobs 4` | 7/7；[日志](logs/cache-index-20261122/delivered-clippy.log) |
| `cargo xtask test --since 12165ea5f49233eeac9079bb4c72a687bbd7632e` | 实际选中 17 包全部通过，`ax-fs-ng` 四个组合通过相同边界检查；[日志](logs/cache-index-20261122/delivered-std.log) |
| 双架构 `cargo xtask starry build`，原 around-batch 配置 | 两架构成功；[LA64](logs/cache-index-20261122/delivered-build-la64.log)、[RV64](logs/cache-index-20261122/delivered-build-rv64.log) |
| 客户机产物与首次计时版本比较 | 两架构 `.bin`、`.text`、`.rodata`、`.data` 完全相同；[逐项身份](logs/cache-index-20261122/delivered-runtime-comparison.json) |
| 格式、差异、接缝 | Cargo fmt、定向 Rustfmt、`git diff --check` 与 [check-seams](logs/cache-index-20261122/delivered-seams.log) 均通过 |

含调试信息的 ELF 有差异，正式执行二进制保持逐字节一致。
因此复用同一客户机代码已经取得的双架构内核、ABI 和无采样计时证据，不把新类型约束描述成
额外的运行时提速。最终冻结文件位于 `delivered-<arch>/`，对应源码哈希已与根工作区核对；
未采用的批次原型仅保留在实验工作树及日志中。

### 4.8 提交后复测

实现已提交为 `9bcd2dfb9e4e23a924c9d23199d812da73bc2708`。从干净的根工作区通过
`cargo xtask starry build --config venuos/configs/build-<arch>-qemu-fault-around-batch.toml`
重新构建，两架构客户机 `.bin` 与第 4.7 节的最终验证产物逐字节一致。
本轮分别使用三组互不重叠的物理核和独立磁盘副本，LA64 固定 12 vCPU、RV64 固定 8 vCPU，
均为 8 GiB 内存、官方 QEMU 10.0.2。每轮启动前核对镜像页缓存为 0；官方预构建仍会预热
正式计时的输入。CPU 按 NUMA 节点绑定并预留 SMT 同胞，宿主内存保持默认放置策略。

| 架构 | 三轮正式耗时 / 秒 | 中位数 / 秒 | 范围 / 秒 | 最大宿主 RSS / GiB | 输出字节 |
| --- | --- | --- | --- | --- | --- |
| LA64 | 811.91, 815.56, 807.01 | 811.91 | 807.01–815.56 | 2.994 | 1714568 |
| RV64 | 980.64, 976.72, 986.37 | 980.64 | 976.72–986.37 | 3.175 | 1681000 |

六轮官方脚本及判分均成功；计时未启用 metrics 或 qperf。随后对同一冻结内核分别执行一次
完整编译采样，使用 QEMU 11.1.1 与 qperf 全局内核 19 Hz、栈深上限 256、队列 4096、
回调步长 256。`buildstorm-profile.py::analyze_qperf()` 核对运行地址与 ELF，按串口接收时间
近似划分编译区间；三个区间的折叠栈权重逐项相加相等，无丢失或重复。

| 架构 | 原始 / 编译段样本 | 编译段仅有叶的样本 | 实际最大栈深 | 火焰图 |
| --- | --- | --- | --- | --- |
| LA64 | 27,617 / 26,166 | 69 | 37 | [编译段](logs/flamegraph-single-20261123/full-la64/la64-1/timed/flamegraph.svg)、[完整会话](logs/flamegraph-single-20261123/full-la64/la64-1/full/flamegraph.svg)、[非计时](logs/flamegraph-single-20261123/full-la64/la64-1/non-timed/flamegraph.svg) |
| RV64 | 35,121 / 32,763 | 150 | 36 | [编译段](logs/flamegraph-single-20261123/full-rv64/rv64-1/timed/flamegraph.svg)、[完整会话](logs/flamegraph-single-20261123/full-rv64/rv64-1/full/flamegraph.svg)、[非计时](logs/flamegraph-single-20261123/full-rv64/rv64-1/non-timed/flamegraph.svg) |

两次采样的 `dropped_samples`、`sample_failures`、坏记录和栈深截断样本均为 0。仅有叶的样本
保留在图中，不能视为成功恢复的完整调用链。额外的 `timed-inline/` 解析保留相同样本集合，
用来核对索引锁的类型与调用来源。以下比例的分母为编译段内核 CPU 样本，调用链项可相互
重叠，不能相加，也不代表阻塞墙钟时间或整个编译的耗时比例。

| 样本位置 | LA64 | RV64 |
| --- | --- | --- |
| `memcpy` 两个实现的叶样本 | 3,467（13.250%） | 3,240（9.889%） |
| `MmPin::handle_page_fault_result` 调用链 | 13,970（53.390%） | 12,444（37.982%） |
| `CachedFile::pin_read_page_window` 调用链 | 346（1.322%） | 407（1.242%） |
| `MappingOperation::with_current_page_backing` 调用链 | 463（1.769%） | 398（1.215%） |
| 包含 `CacheIndex` 的 PI 慢路径调用链 | 6（0.023%） | 3（0.009%） |

共享索引 PI 慢路径的 CPU 占比已很低，缺页总路径与内存复制仍有明显开销。本节先完成
StarryOS 独立复测，后续同输入的 Linux 参考批次见第 4.9 节；采样耗时不计入正式成绩。
逐项身份、绑核、缓存前置条件、成功标记与样本分区的核对结果见
[审计记录](logs/flamegraph-single-20261123/audit.json)，原始逐轮数据见
[计时汇总](logs/flamegraph-single-20261123/timing-summary.json)，热点计数及其计算脚本位于
[本轮目录](logs/flamegraph-single-20261123/)。

### 4.9 Linux 参考复测

Linux 6.12.116 使用第 4.8 节完全相同的镜像字节、官方 BuildStorm 脚本、物理 CPU 组与
QEMU 10.0.2，LA64 固定 12 vCPU、RV64 固定 8 vCPU，均为 8 GiB。两系统分批运行，
没有交错配对；三组独立磁盘副本在启动前清空宿主页缓存，预构建仍会预热正式编译的输入。
Linux 的原始内核、配置和 ELF 分别冻结于 `linux-reference-20261123/prepared-<arch>/`，
三轮均使用原始内核，未加载 qperf 或新增内核计数器。

| 架构 | Linux 三轮 / 秒 | Linux 中位数 / 秒 | StarryOS 中位数 / 秒 | StarryOS 耗时增加 | Linux 最大宿主 RSS / GiB |
| --- | --- | --- | --- | --- | --- |
| LA64 | 739.55, 745.26, 740.99 | 740.99 | 811.91 | 9.57% | 3.863 |
| RV64 | 603.89, 591.74, 588.22 | 591.74 | 980.64 | 65.72% | 2.943 |

六轮官方脚本与判分均成功，输出大小与 StarryOS 相同：LA64 为 1,714,568 字节，RV64 为
1,681,000 字节。LA64 的参考 Linux 为 16 KiB 基页，StarryOS 为 4 KiB；RV64 两者均为
4 KiB。这是现有基线的配置差异，独立批次的中位数差距不能归因为某一个内核机制的收益。
逐轮结果和差距公式见 [计时汇总](logs/linux-reference-20261123/timing-summary.json)。

完整任务的火焰图另外采集，使用 QEMU 11.1.1、同一 qperf 插件、全局内核 19 Hz、
256 帧上限、队列 4096 与回调步长 256。原始 Linux ELF 没有 `.debug_info`，LA64 也未保留帧指针，
因此从副本构建 `6.12.116-qperf` 采样内核，开启 DWARF4，并通过
`KCFLAGS=-fno-omit-frame-pointer -fno-optimize-sibling-calls` 保留 C 帧链。驱动与基页配置
保持原基线；配置差异和完整构建命令分别保存于
[LA64](logs/linux-reference-20261123/prepared-profile-la64/manifest.json) 与
[RV64](logs/linux-reference-20261123/prepared-profile-rv64/manifest.json)。采样内核的耗时不纳入上表。

`profile-linux.py::address_proof()` 将客户机 `/proc/kallsyms` 的 `_stext`、`start_kernel` 和
`handle_mm_fault` 与正在运行的 ELF 逐项对照，两架构装载偏移均为 0。LA64 用 `nokaslr`，
RV64 沿用原配置关闭内核地址随机化。编译命令及实际
`handle_mm_fault` 汇编同时核对帧指针与返回地址布局，双架构短采样通过后才运行完整任务。

| 架构 | 原始 / 编译段内核样本 | 编译段仅有叶的样本 | 实际最大栈深 | Linux 火焰图 |
| --- | --- | --- | --- | --- |
| LA64 | 10,588 / 10,150 | 982（9.67%） | 27 | [编译段](logs/linux-reference-20261123/full-la64/la64-1/timed/flamegraph.svg)、[完整会话](logs/linux-reference-20261123/full-la64/la64-1/full/flamegraph.svg)、[非计时](logs/linux-reference-20261123/full-la64/la64-1/non-timed/flamegraph.svg) |
| RV64 | 12,694 / 12,264 | 2233（18.21%） | 28 | [编译段](logs/linux-reference-20261123/full-rv64/rv64-1/timed/flamegraph.svg)、[完整会话](logs/linux-reference-20261123/full-rv64/rv64-1/full/flamegraph.svg)、[非计时](logs/linux-reference-20261123/full-rv64/rv64-1/non-timed/flamegraph.svg) |

两次完整编译采样均成功，丢样、采样失败、坏记录和栈深截断均为 0。完整会话、编译与
非计时区间的折叠栈权重逐项互补；边界由串口接收时间近似确定。仅有叶的样本仍保留在图中。
两系统仅有叶的样本比例不同，比较祖先调用链宽度时须结合该覆盖差异。
火焰图覆盖地址筛选后的常驻内核 text，不含用户态 CPU 栈；图宽表示各自区间的样本占比，
不能直接当作整个编译的耗时或锁阻塞时间。

[双栏对照页](logs/linux-reference-20261123/comparison.html) 可切换架构与采样区间，并分别缩放、
搜索两系统的火焰图。页面的响应式 SVG 副本只开启 Inferno 的 `fluiddrawing` 开关，原始样本
与图形数据保持不变。实际启动命令、绑核、内核及镜像身份、运行地址、官方成功标记与样本
分区的核对结果见 [审计记录](logs/linux-reference-20261123/audit.json)，原始证据及重现脚本
保留在 [本轮目录](logs/linux-reference-20261123/)。

## 5. 系统调用兼容性

`CachedFileShared` 的准入同时经过普通文件 I/O、映射与写回入口。对照按实际状态所有者
和已经执行的系统级路径给出，不将静态检查或编译负载成功替代具体 ABI 语义证据。

### 5.1 核对范围

本次改变全局 inode 缓存的同步准入，核对范围是经过该缓存的普通文件数据、私有映射和回收。
`正确` 只覆盖表内明确执行的路径，不代表该入口全部参数、权限、错误优先级或并发组合。
错误参数在原有入口处处理，本次没有调整检查顺序或错误转换；缺少直接系统回归的其他缓存调用方
保留 `无法确认`，不把组件测试或完整编译成功提升为全部 ABI 已兼容。

编号分别按 LA64/RV64 给出，取自 Linux v6.12 的
[asm-generic/unistd.h](https://github.com/torvalds/linux/blob/v6.12/include/uapi/asm-generic/unistd.h)。
数据和缓存成员关系由 inode 的 `CachedFileShared` 所有，进程地址空间中的 `MappingSlot`、
反向映射与 TLB 回执继续由 MM 生命周期管理。普通用户指针可能触发缺页的其他入口
不因此被宣称已经完整核对。直接 ABI 证据统一指第 4.6 节同源程序的双架构 Starry 与 Linux 运行。

### 5.2 逐入口结论

表中分别追踪读入、写回、映射和生命周期入口。不同参数解释或状态所有者的入口保留独立行，
未执行路径的 Linux 基准是后续补证的依据，不据此推定 Starry 的实际返回结果。

| 系统调用/编号 | Linux 基准与稳定链接 | Linux 可观察语义 | StarryOS 入口与调用链 | 实现结论 | 测试与证据 |
| --- | --- | --- | --- | --- | --- |
| read / LA64=63,RV64=63 | [v6.12 read_write.c][linux-rw] | 普通文件跨页读取返回实际字节并推进偏移 | `sys_read → File.read → CachedFile.read_at → try_copy_cached_page`；inode 缓存 | 正确 | 直接 ABI：16 字节跨页内容 |
| readv / LA64=65,RV64=65 | [v6.12 read_write.c][linux-rw] | 按 iovec 次序返回实际字节并推进偏移 | `sys_readv → IoVectorBuf → File.read → CachedFile.read_at` | 正确 | 直接 ABI：两个向量共 17 字节 |
| pread64 / LA64=67,RV64=67 | [v6.12 read_write.c][linux-rw] | 正偏移整页读取，不修改打开描述偏移 | `sys_pread64 → file_or_espipe → FileBackend.read_at → CachedFile` | 正确 | 直接 ABI：整页内容 |
| preadv / LA64=69,RV64=69 | [v6.12 read_write.c][linux-rw] | 正偏移向量读取，低高偏移参数组成位置 | `sys_preadv → offset_from_hilo → sys_preadv2 → read_at` | 正确 | 直接 ABI：正偏移跨页 17 字节 |
| preadv2(flags=0) / LA64=286,RV64=286 | [v6.12 read_write.c][linux-rw] | flags=0 的正偏移向量读取 | `sys_preadv2 → validate_rwf_flags → IoVectorBuf → read_at` | 正确 | 直接 ABI：正偏移跨页 17 字节；不外推 RWF flags |
| fsync / LA64=82,RV64=82 | [v6.12 sync.c][linux-sync] | 普通脏文件同步后返回 0，读取保留数据 | `sys_fsync → File.inner.sync(false) → WritebackPages → backing.sync` | 正确 | 直接 ABI：写入、同步、整页读取；组件写回生命周期 |
| fdatasync(干净文件) / LA64=83,RV64=83 | [v6.12 sync.c][linux-sync] | 已同步文件的数据同步返回 0 | `sys_fdatasync → sync(true) → WritebackPages::begin` | 正确 | 直接 ABI：fsync 后 fdatasync；验证干净扫描跳过 |
| fdatasync(脏文件) / LA64=83,RV64=83 | [v6.12 sync.c][linux-sync] | 同步脏数据及恢复数据所需元数据 | `sys_fdatasync → sync(true) → WritebackPages`；inode 缓存 | 无法确认 | 组件写回通过；缺少该入口脏数据定向系统回归 |
| mmap(私有文件) / LA64=222,RV64=222 | [v6.12 filemap.c][linux-filemap] | 私有只读页、部分 EOF 零尾，写入经 COW | `sys_mmap → MmPin fault → CowBackend → CacheIndex → PTE/MappingSlot` | 正确 | 直接 ABI：四页、EOF 零尾、后续 COW；内核并发发布与回滚 |
| mmap(共享可写文件) / LA64=222,RV64=222 | [v6.12 filemap.c][linux-filemap] | 共享写入与文件缓存保持一致并参与写回 | `sys_mmap → FileBackend → FilePageDomain → CachedFile`；inode 与 MM | 无法确认 | 本轮直接 ABI 使用私有映射 |
| munmap / LA64=215,RV64=215 | [v6.12 mmap.c][linux-mmap] | 解除已映射区间并释放映射资源 | `sys_munmap → MM unmap → MappingSlot retire → 缓存 pin/TLB 回执` | 正确 | 直接 ABI：解除两个窗口；内核 owner 生命周期 |
| mprotect / LA64=226,RV64=226 | [v6.12 mprotect.c][linux-mprotect] | 私有映射加写后 COW，恢复只读 | `sys_mprotect → MM protection transaction → CowBackend/PTE` | 正确 | 直接 ABI：READ→READ+WRITE→READ，文件内容隔离 |
| mremap(FIXED+MAYMOVE) / LA64=216,RV64=216 | [v6.12 mremap.c][linux-mremap] | 等长移动映射，目标内容保持 | `sys_mremap → MM move transaction → MappingSlot/rmap` | 正确 | 直接 ABI：固定目的地址、移动后逐页读取 |
| madvise(DONTNEED) / LA64=233,RV64=233 | [v6.12 madvise.c][linux-madvise] | 丢弃私有修改，后续读取恢复文件内容 | `sys_madvise → MM advice → CowBackend retire/refault → CachedFile` | 正确 | 直接 ABI：COW 后 DONTNEED 再读取 |
| madvise(PAGEOUT) / LA64=233,RV64=233 | [v6.12 madvise.c][linux-madvise] | 尽力回收，必要时写回文件脏页 | `sys_madvise → fragment.pageout → CachedFile pageout/writeback` | 无法确认 | 缺少本轮定向系统回归 |
| madvise(REMOVE) / LA64=233,RV64=233 | [v6.12 madvise.c][linux-madvise] | 文件打洞与共享映射失效 | `sys_madvise → punch_shared_file_backend → CachedFile.operate_range` | 无法确认 | 缺少本轮定向系统回归 |
| madvise(POPULATE_READ) / LA64=233,RV64=233 | [v6.12 madvise.c][linux-madvise] | 显式填充可读映射，传播填充失败 | `sys_madvise → MmPin.populate_advised_range → fault preparation` | 无法确认 | 缺少本轮定向系统回归 |
| madvise(POPULATE_WRITE) / LA64=233,RV64=233 | [v6.12 madvise.c][linux-madvise] | 显式填充可写页，必要时完成 COW | `sys_madvise → populate_advised_range(Write) → CowBackend` | 无法确认 | 缺少本轮定向系统回归 |
| mincore / LA64=232,RV64=232 | [v6.12 mincore.c][linux-mincore] | 每个实际基页输出一个驻留位 | `sys_mincore → MM resident/cache observation → CachedFile` | 正确 | 直接 ABI：四个实际基页；Linux LA64 16 KiB 复核 |
| truncate / LA64=45,RV64=45 | [v6.12 truncate.c][linux-truncate] | 路径缩短文件，后续越 EOF 访问 SIGBUS | `sys_truncate → resolve/permission → File.set_len → CachedFile → MM endpoint` | 正确 | 直接 ABI：路径缩短后 SIGBUS，未越界页保留 |
| ftruncate / LA64=46,RV64=46 | [v6.12 open.c][linux-open] | fd 缩短/增长，失效旧页，增长区间补零 | `sys_ftruncate → File.access(WRITE).set_len → CachedFile resize → MM` | 正确 | 直接 ABI：增长、重写、清零、缩零后 SIGBUS |
| clone(SIGCHLD) / LA64=220,RV64=220 | [v6.12 fork.c][linux-fork] | 独立子 MM 的私有修改不污染父进程 | `sys_clone → clone MM → CowBackend/MappingSlot → 缓存 backing` | 正确 | 直接 ABI：父子两页 COW 内容与退出状态 |
| clone3(flags=0) / LA64=435,RV64=435 | [v6.12 fork.c][linux-fork] | clone_args 指定 SIGCHLD，创建独立 MM | `sys_clone3 → clone_args → clone MM → CowBackend` | 正确 | 双架构直接 ABI，无 clone3 跳过 |
| execve / LA64=221,RV64=221 | [v6.12 exec.c][linux-exec] | 加载新执行映像，退役旧 MM 与文件映射 | `sys_execve → ELF loader → cached read → MM replacement/retire` | 正确 | 直接 ABI：子程序成功标记和退出；内核 owner 退役 |
| execveat(flags=0) / LA64=281,RV64=281 | [v6.12 exec.c][linux-exec] | AT_FDCWD、普通路径执行并替换 MM | `sys_execveat → 路径/flags → exec loader → MM replacement` | 正确 | 直接 ABI：绝对路径、flags=0 的子程序标记 |
| exit / LA64=93,RV64=93 | [v6.12 exit.c][linux-exit] | 子任务退出，最终 MM 释放文件映射 | `sys_exit → do_exit → MM lifecycle → MappingSlot/pin retire` | 正确 | 直接 ABI：子进程退出状态；内核 owner 生命周期 |
| exit_group(单线程组) / LA64=94,RV64=94 | [v6.12 exit.c][linux-exit] | 终止单线程组并释放最终 MM | `sys_exit_group → group exit → MM lifecycle` | 正确 | 直接 ABI：exec 子程序退出；不外推多线程竞争 |
| write / LA64=64,RV64=64 | [v6.12 read_write.c][linux-rw] | 普通文件写入、偏移推进与脏页记账 | `sys_write → File.write → CachedFile.write_at_with_completion` | 无法确认 | 组件脏页与并发测试通过；缺少本轮直接入口回归 |
| writev / LA64=66,RV64=66 | [v6.12 read_write.c][linux-rw] | 向量写入与部分完成 | `sys_writev → IoVectorBuf → File.write → CachedFile` | 无法确认 | 缺少本轮直接入口回归 |
| pwrite64 / LA64=68,RV64=68 | [v6.12 read_write.c][linux-rw] | 指定偏移写入，不推进打开描述偏移 | `sys_pwrite64 → FileBackend.write_at → CachedFile` | 无法确认 | ABI 夹具用 libc pwrite 准备内容，未作为完整直接入口回归 |
| pwritev / LA64=70,RV64=70 | [v6.12 read_write.c][linux-rw] | 组成指定偏移后向量写入 | `sys_pwritev → sys_pwritev2 → CachedFile.write_at` | 无法确认 | 缺少本轮直接入口回归 |
| pwritev2 / LA64=287,RV64=287 | [v6.12 read_write.c][linux-rw] | flags 与 offset 决定定位或顺序写入 | `sys_pwritev2 → validate_rwf_flags → File.write 或 FileBackend.write_at → CachedFile` | 无法确认 | 缺少本轮直接入口回归 |
| sync / LA64=81,RV64=81 | [v6.12 sync.c][linux-sync] | 同步文件系统脏数据与元数据 | `sys_sync → sync_all_cached_files → WritebackPages` | 无法确认 | 缺少本轮直接入口回归；不宣称全部挂载语义一致 |
| syncfs / LA64=267,RV64=267 | [v6.12 sync.c][linux-sync] | 同步 fd 所属文件系统并报告错误 | `sys_syncfs → sync_all_cached_files → filesystem.flush` | 无法确认 | 缺少本轮直接入口回归 |
| msync / LA64=227,RV64=227 | [v6.12 msync.c][linux-msync] | 同步共享文件映射的指定范围 | `sys_msync → shared_file.writeback_range → CachedFile` | 无法确认 | 缺少本轮共享写映射定向回归 |
| fallocate / LA64=47,RV64=47 | [v6.12 open.c][linux-open] | 预分配或范围修改保持缓存与文件一致 | `sys_fallocate → File.operate_range → CachedFile resize/mapping update` | 无法确认 | 缺少本轮直接入口回归 |
| sendfile / LA64=71,RV64=71 | [v6.12 read_write.c][linux-rw] | 文件输入向另一 fd 传送实际字节 | `sys_sendfile → do_send(SendFile) → file read/write → CachedFile` | 无法确认 | 缺少本轮直接入口回归 |
| copy_file_range / LA64=285,RV64=285 | [v6.12 read_write.c][linux-rw] | 指定两个文件范围复制并返回实际字节 | `sys_copy_file_range → do_send → positioned file read/write → CachedFile` | 无法确认 | 缺少本轮直接入口回归 |
| splice / LA64=76,RV64=76 | [v6.12 splice.c][linux-splice] | 管道与文件间传送，维护偏移与部分完成 | `sys_splice → pipe/file transfer → CachedFile` | 无法确认 | 缺少本轮直接入口回归 |
| openat(O_TRUNC) / LA64=56,RV64=56 | [v6.12 open.c][linux-open] | 成功打开时截断并撤销旧缓存映射 | `sys_openat → OpenOptions → FileBackend.set_len → CachedFile` | 无法确认 | 本轮直接截断回归不替代 O_TRUNC 门禁 |
| openat2(O_TRUNC) / LA64=437,RV64=437 | [v6.12 open.c][linux-open] | open_how 与 resolve 门禁通过后执行截断 | `sys_openat2 → open_how/resolve → OpenOptions 或 sys_openat → set_len → CachedFile` | 无法确认 | 缺少本轮直接入口回归 |
| io_submit / LA64=2,RV64=2 | [v6.12 aio.c][linux-aio] | AIO 读写与同步通过完成事件报告结果 | `sys_io_submit → execute_request → execute_read/execute_fsync → CachedFile` | 无法确认 | 缺少本轮 AIO 定向系统回归 |
| io_uring_enter / LA64=426,RV64=426 | [v6.12 io_uring.c][linux-uring] | 提交读写/同步请求并形成完成项 | `sys_io_uring_enter → execute_sqe → sys_read/pread/fsync 等 → CachedFile` | 无法确认 | 缺少本轮 io_uring 定向系统回归 |

[linux-rw]: https://github.com/torvalds/linux/blob/v6.12/fs/read_write.c
[linux-sync]: https://github.com/torvalds/linux/blob/v6.12/fs/sync.c
[linux-filemap]: https://github.com/torvalds/linux/blob/v6.12/mm/filemap.c
[linux-mmap]: https://github.com/torvalds/linux/blob/v6.12/mm/mmap.c
[linux-mprotect]: https://github.com/torvalds/linux/blob/v6.12/mm/mprotect.c
[linux-mremap]: https://github.com/torvalds/linux/blob/v6.12/mm/mremap.c
[linux-madvise]: https://github.com/torvalds/linux/blob/v6.12/mm/madvise.c
[linux-mincore]: https://github.com/torvalds/linux/blob/v6.12/mm/mincore.c
[linux-truncate]: https://github.com/torvalds/linux/blob/v6.12/mm/truncate.c
[linux-open]: https://github.com/torvalds/linux/blob/v6.12/fs/open.c
[linux-fork]: https://github.com/torvalds/linux/blob/v6.12/kernel/fork.c
[linux-exec]: https://github.com/torvalds/linux/blob/v6.12/fs/exec.c
[linux-exit]: https://github.com/torvalds/linux/blob/v6.12/kernel/exit.c
[linux-msync]: https://github.com/torvalds/linux/blob/v6.12/mm/msync.c
[linux-splice]: https://github.com/torvalds/linux/blob/v6.12/fs/splice.c
[linux-aio]: https://github.com/torvalds/linux/blob/v6.12/fs/aio.c
[linux-uring]: https://github.com/torvalds/linux/blob/v6.12/io_uring/io_uring.c
