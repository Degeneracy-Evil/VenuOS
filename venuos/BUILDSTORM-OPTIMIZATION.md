# BuildStorm 性能候选问题与优化参考

本文记录 2026-11-17 的负载分析与候选清单，供后续 profiling 和单项优化实验使用。
源码检查基于 Venuos `aa50208005533750fdcc1c18e0e8a84edd7fa8b2`；运行数据来自
`profiling-20261117-210219` 批次的冻结资产，运行内核身份以该批次 manifest 为准。
第 1–5 节保留当时的候选依据；第 6 节记录 2026-11-18 分段数据后的首轮实验。
目前没有已确认的优化收益。

## 1. 负载与测量边界

BuildStorm 测量客户机内完整编译命令的墙钟时间。分析应区分编译器自身的依赖和串行阶段、
内核执行成本、阻塞等待，以及宿主 QEMU 的模拟开销；CPU 使用率不能独立解释这些因素。

### 1.1 官方执行流程

[官方脚本](upstream/buildstorm/buildstorm_testcode.sh)固定客户机工具链为
`nightly-2026-05-28`，设置 `CARGO_NET_OFFLINE=true`，编译对象是镜像内的
`/work/tgoskits`，不是本仓库。宿主侧编译 Venuos 使用的 Rust 版本和 Fat LTO 配置不能
直接用来解释客户机负载。

1. 检查 `rustc`、`cargo`，编译并执行 minibuild。
2. 删除脚本指定的 `target/$AXTGT`，预构建 `tg-xtask`；这些步骤不计入正式编译时间。
3. 通过 `/proc/uptime` 记录开始时间，执行
   `timeout 14400 cargo xtask arceos build -p arceos-helloworld --arch "$AXARCH"`。
4. 输出经过管道和 `tee`，命令结束后记录时间并检查退出状态、产物存在性与大小。

目标目录会清理，但工具产物和文件缓存可能已被前置阶段预热，因此不能称为完全冷启动。
计时结束后的产物检查与最终 `sync` 不属于同一计时窗口；不得通过改变计时或持久化语义制造收益。

### 1.2 内核侧压力

从编译流程和参考项目经验看，需要调查的压力主要集中在文件访问、内存管理和多进程协作。
下列关联是观测方向，不是本批次已完成的系统调用次数统计。

| 运行特征 | 候选开销 | 应观察的现象 |
| --- | --- | --- |
| 多个 rustc 进程与 LLVM 工作线程 | 分配器竞争、并发缺页、同步与跨核唤醒 | 锁等待、可运行任务数、唤醒至执行延迟 |
| 读取源码、编译器、库和依赖元数据 | 文件页缓存、私有文件映射、路径解析 | 缺页与缓存命中率、重复读取、元数据访问 |
| 大量匿名内存与映射调整 | 分配、清零、权限修改、TLB 刷新 | 每类缺页成本、清零字节数、IPI 与刷新批次 |
| 编译器、构建脚本和链接器启动退出 | 地址空间复制、ELF 加载、回收、管道关闭 | clone/exec/exit 分阶段耗时、EOF 到达时间 |
| 生成对象文件和库 | 脏页回写、元数据更新、块设备排队 | 队列深度、回写等待、请求大小与延迟 |

Cargo 依赖关系和编译器单线程阶段会自然限制并行度。只有确认存在可运行工作仍不能被执行，
才能将低利用率归因到调度；任务全在阻塞时，应先追踪等待对象。

## 2. 当前证据

目前可以确认控制轮完成和部分源码结构限制。记录时 `status.json` 为 `running/count`，
仅 `smoke`、`control` 完成；不能将尚未结束的 count、qperf、latency 轮写为热点证据。

### 2.1 控制轮结果

[双架构控制轮分析](logs/profiling-20261117-210219/analysis-control/comparison.json)按编译窗口
加权统计宿主资源，两架构均完成官方编译。完整测量方法、冻结资产和备份位置见
[PROFILING.md](PROFILING.md)。

| 指标 | RV64 | LA64 |
| --- | ---: | ---: |
| 客户机 vCPU 数 | 8 | 12 |
| 官方编译时间 | 2200.75 s | 1438.59 s |
| 编译窗口平均宿主 CPU 占用 | 3.47 核 | 3.89 核 |
| 占用低于 4 个宿主 CPU 的时间比例 | 62.16% | 49.85% |
| QEMU 峰值 RSS | 3.16 GiB | 2.75 GiB |
| 编译窗口宿主物理写入增量 | 473.16 MiB | 475.12 MiB |
| 当前自检脚本分数 | 136.6/180 | 180/180 |

这些是每架构一次控制轮，不是优化收益或三轮中位数。宿主 CPU 包含模拟器辅助线程，RSS 不是
客户机已用内存；宿主物理读取为零也不能排除客户机文件系统、缓存和块设备成本。
两架构都表现为前段低并行、后段升高，但不能据此认定执行相同代码或具有相同热点。

### 2.2 计分目标

[判分脚本](upstream/buildstorm/judge_buildstorm-glibc.py)的 `time_score()` 使用
`120 × clamp((2B − t) / B, 0, 1)`，当前自检基准为 RV `1616.09 s`、LA `1985.21 s`。
RV 本轮需要减少 `584.66 s`，约 `26.57%`，才能达到当前自检的满时间分；LA 已达到。
正式平台可替换基准，因此这只是研发参考。

计算必须以判分脚本为准：当 `t ≤ B` 时均为满时间分。例如 `B=1616 s` 时，
`t=400/800/1200 s` 都是 120 分；既有 [BUILDSTORM.md](BUILDSTORM.md) 第 1 节的部分
换算示例与公式不一致，本次只记录这个文档问题，未修改该文件。

## 3. 参考项目

参考项目用于提出假设和识别已知失败模式，不用于预测 Venuos 的加速比例。以下本地链接依赖
同级参考检出，不属于 Venuos 仓库资产；复查时应核对记录的提交和原始测量条件。

### 3.1 MossOS

参考检出 `../T202610617999569-3165`，提交
`2d1889c8efc05c424dda36a55b12b692234161fb`。
[BuildStorm 报告源稿](../../T202610617999569-3165/docs/buildstorm-report/main.typ)记录旧版
StarryOS 派生实现中的 COW/文件缺页链路约占 mutex 累计等待的 `84.92%`。
累计等待跨任务求和，不能当作墙钟占比。

报告的 LA `8 vCPU/8 GiB`、QEMU 10.0.2 三轮中位数从 `993.08 s` 降到 `354.27 s`；
folio 与只读文件页直映组合阶段降至 `424.94 s`。这一组合收益不能拆分归因，也不能直接与
本项目 LA 12 vCPU 数据比较。值得参考的机制包括锁外缺页准备、只读页直映、批量缓存与
fault-around、按 VMA 修改权限、锁外文件数据 I/O、批量回收与 TLB 刷新。

[迁移与回退记录](../../T202610617999569-3165/docs/smp-scheduler-optimization-migration.md)
还保留了 PCP 和 COW 直接引用表未获得稳定收益而回退的实验。该记录与最终组合报告处于不同
阶段，不能用最终收益替代早期单项实验结论。futex 重排丢唤醒、退出后管道写端残留导致 EOF
无法到达，则适合作为后续压力回归的故障模型。

### 3.2 EvilOS 与 Kairix

参考检出 `../evilos`，提交 `a86dcbbad9f290a4bd5b4c2f5a87722210a478be`。
其[历史性能资料](../../evilos/docs/upstream/kairix/performance.md)来自上游 Kairix，
不能描述为本次 EvilOS 的新测量或本项目复现结果。

历史报告中，magazine 命中率约 `99.3%` 时仍受到全局 refill/drain 锁竞争影响。
包含 per-CPU slab、buddy 结构调整和匿名页批量优化的组合，将主编译从 `2584.38 s`
降到 `1267.53 s`。这支持检查全局分配器串行化，但不能将全部收益归给 slab。
报告还保留了版本表头冲突与未完成基线的证据限制，应沿用这些限制。

## 4. 候选清单

优先级表示调查和实验顺序，不表示已确认缺陷或收益。标为“结构已确认”的条目只能说明代码
存在串行边界；是否值得修改仍取决于真实负载的次数、持锁时间和等待比例。

### 4.1 优先调查项

以下三项有具体源码入口，适合在完整 profiling 后选择其中一项建立最小对照实验。
已有锁承担生命周期和发布协议，优化必须保留这些保证。

| 编号 | 优先级与证据 | 候选问题和方向 | 源码锚点 | 决策指标 |
| --- | --- | --- | --- | --- |
| BS-01 | P1，结构已确认 | per-CPU slab 外层仍通过全局 `heap_gate` 串行化字节分配/释放，并更新全局 `usages` 锁；研究本地分配、远程释放和 slab 回收协议后缩小锁范围，不直接删锁 | [buddy_slab.rs](../memory/ax-alloc/src/buddy_slab.rs)：`GlobalAllocator::alloc/dealloc`、`heap_gate`、`usages` | 分配次数、锁等待与持锁时间、远程释放比例、关中断时长 |
| BS-02 | P1，批量提交候选 | 已有只读直映和锁外缺页准备，仍需调查逐页 PTE/owner 提交开销；评估相邻已缓存页的有界 fault-around | [lifecycle.rs](../os/StarryOS/kernel/src/mm/aspace/lifecycle.rs)：`resolve_page_fault_plan()`；[aspace/mod.rs](../os/StarryOS/kernel/src/mm/aspace/mod.rs)：`apply_prepared_page_fault()` | 文件缺页次数、命中缓存后的处理时间、提交锁占比、重试率 |
| BS-03 | P1，结构已确认，需 I/O 热点支持 | VirtIO 只有一个硬件队列，且一个 `pending` 请求未完成就返回 `QueueFull`；评估同队列多在途，再考虑多队列，单纯增加描述符数量不能解除此限制 | [block.rs](../drivers/ax-driver/src/virtio/block.rs)：`max_io_queues()`、`VirtioBlockQueue::pending`、`submit_batch_owned()` | 软件排队长度、实际在途数、完成延迟、缺页等待块 I/O 的比例 |

BS-01 的全局锁保护远程释放发布与 slab 回收之间的关系；BS-02 必须保留 VMA/PTE 前像、
文件失效和 EOF 检查；BS-03 必须覆盖 DMA 所有权、完成关联、背压、flush 顺序和设备复位。
这些都是具体实现前必须明确的边界，不是当前已复现的错误。

### 4.2 后续候选项

以下方向在历史项目中出现过，但当前代码已经具有部分对应机制。先测量剩余成本，避免重复
实现 COW、预读、异步 I/O、rseq 或现有回收机制。

| 编号 | 优先级 | 候选方向 | 当前依据与源码锚点 | 决策指标 |
| --- | --- | --- | --- | --- |
| BS-04 | P2 | 页分配批处理与有界 PCP | [GlobalAllocator::alloc_pages/dealloc_pages](../memory/ax-alloc/src/buddy_slab.rs)仍访问共享 buddy 与统计；只有确认竞争后才试验 order-0 本地缓存及批量归还 | buddy 锁竞争、清零占比、页分配次数、缓存滞留与回收成本 |
| BS-05 | P2 | fork/退出时页表与所有权批处理 | [AddrSpace::try_clone](../os/StarryOS/kernel/src/mm/aspace/mod.rs)、[CowBackend::clone_map](../os/StarryOS/kernel/src/mm/aspace/backend/cow.rs)已有 COW 与驻留页遍历；检查引用登记、回收和刷新批次的实际成本 | clone/exec/exit 分阶段耗时、遍历页数、TLB/IPI 次数、回收积压 |
| BS-06 | P2 | 页缓存与写回减少复制及锁内工作 | [fill_page_window](../fs/ax-fs-ng/src/file/cache/fill/mod.rs)已有并发 miss 合并；[WritebackPages::prepare_batch](../fs/ax-fs-ng/src/file/cache/writeback/batch.rs)在锁内复制页面到连续暂存区 | 复制字节数、重复加载率、预读有效率、脏页节流、写回批次大小 |
| BS-07 | P2，条件触发 | 调度与 futex/pipe 唤醒 | 以[ax-task](../components/ax-task/src)和[系统调用同步层](../os/StarryOS/kernel/src/syscall/sync)为入口；仅在有就绪任务而 CPU 空闲或唤醒延迟异常时提高优先级 | 每核运行队列、唤醒至执行延迟、迁移、阻塞栈 |
| BS-08 | P3 | VFS 路径与元数据访问 | [目录缓存](../fs/axfs-ng-vfs/src/node/dir/cache.rs)和[ext4 读取](../fs/ax-fs-ng/src/fs/ext4/rsext4/fs/read.rs)已有缓存和锁外 I/O；查失效、回退及重复分配后再优化 | openat/stat/readlink/getdents 次数与耗时、命中率、目录锁竞争 |

文件页缓存当前预读窗口最多 32 页，写回批次最多 256 页；这些是不同层次的边界。
`DISK_PAGE_CACHE_CAP=512` 也不是整个系统缓存上限：`CachedFileShared::disk_reclaim_target()`
按文件长度调整保留目标，单文件目标最高按 256 MiB 计算。不能根据常量名直接提出扩容结论。

### 4.3 正确性观察项

MossOS 的失活经验值得纳入回归，但目前没有证据证明 Venuos 具有相同缺陷。若观测到长时间
停顿，先保存任务状态、等待对象和对应 ELF，再决定是否形成修复项。

| 编号 | 故障模型 | 应保留的证据 |
| --- | --- | --- |
| BS-C01 | futex 重排或等待条目回收期间丢唤醒 | 源/目标队列状态、等待者生命周期、可控制交错的复现 |
| BS-C02 | 子进程退出或 exec 后管道写端残留，父进程等待 EOF | FD 表共享关系、端点引用、exit/exec/close 与 wait 的顺序 |
| BS-C03 | 缺页并发优化破坏文件失效、COW 或 TLB 回收顺序 | truncate/munmap/mprotect 交错、PTE 前像、物理页与远端刷新确认 |

本清单不构成系统调用兼容性审查结论。实际修复时仍需追踪完整语义并证明同一回归在错误实现
上失败、修复后通过，不能用编译成功或一次 BuildStorm 完成替代。

## 5. 实验推进

实施前先完成正在运行的观测批次，用同一冻结输入关联阶段、内核栈与等待原因。
这里记录下一步的判定条件，不授权或启动额外实验。

### 5.1 选择首项实验

BS-01、BS-02、BS-03 中优先选择真实负载证据最强的一项。eBPF 调用时延可能包含阻塞，
并发线程的累计时延不能当成墙钟占比；qperf 的内核过滤样本只代表内核样本分布。
还应测量系统调用之外的缺页、分配器、TLB 和块请求路径，避免仅按 syscall 次数排序。

LA 可以用于共享路径的快速筛选；改成单跑 LA 前需建立相同单跑方式的控制数据。
保留的改动再验证 RV，体系结构特异改动直接验证受影响架构。不能用 LA 的收益替代 RV 的结论。

### 5.2 保留或回退

每项实现单独记录源码提交、行为回归、无探针前后三轮时间、资源变化与未解决限制。
固定官方镜像、QEMU、RV/LA 的 `8/12 vCPU` 与 `8 GiB`、绑核和并发方式，遵循
[DEVELOPMENT.md](DEVELOPMENT.md) 与 [PROFILING.md](PROFILING.md) 的验证口径。

新增分析、编译或测试进程必须避开正在运行的 QEMU 全部线程及其 SMT 兄弟，按实时 affinity
重新确定可用核；不要永久复用本文记录时的核号。正式计时与插桩分开，收益以完成时间和行为
正确性判断，不能以 CPU 占用变高作为保留理由。

## 6. 首轮分配器实验

本轮以 [三段零丢失结果](OBSERVABILITY.md#85-三段正式编译结果)筛选候选，
实验记录放在 `logs/allocator-ab-20261118/`。先通过已有后端的配置对照缩小范围，
再决定是否值得修改缺页批处理或分配器内部机制。

### 6.1 瓶颈证据

`windowed-20261118/segments-la64/summary.json` 中三段均通过源端、传输、容量与调度完整性门禁。
CPU 栈把缺页列为优先方向，但没有给出缺页次数或互斥锁持有时间。

| 方向 | 当前证据 | 本轮判断 |
| --- | --- | --- |
| BS-02 缺页事务 | `MmPin::handle_page_fault_with_available_memory` 出现在前/中/后段 25.4%/45.7%/50.0% 的内核样本中 | 最强的路径线索；仍不能视为墙钟时间占比 |
| BS-01 内核分配 | 缺页栈内可见 `GlobalAllocator::alloc`；`buddy_slab.rs` 的字节分配/释放仍经全局 `heap_gate`，随后更新 `usages` | 先比较已有后端，不将样本直接归因于锁竞争 |
| BS-07 调度/futex | 三段就绪时延 P95 约 0.164–0.204 ms；futex 完成样本均为零 | 不能确认锁或调度是主要损失，暂不修改唤醒协议 |
| BS-03 块 I/O | 本批次没有块请求排队和设备延迟证据 | 不以单硬件队列结构直接判定 I/O 瓶颈 |

定时器机会采样可能聚集在开中断边界，部分栈达到八帧上限；以上数据只用于确定实验顺序。
源码已有锁外准备、私有只读文件页直映和稀疏范围页表遍历，不能把这些能力重新实现一遍当作优化。
fault-around 会扩大事务范围并影响 VMA/PTE 前像、EOF、失效与回滚边界，本轮尚无子步骤证据支持这项复杂改动。

### 6.2 候选与约束

候选配置 [build-loongarch64-qemu-tlsf.toml](configs/build-loongarch64-qemu-tlsf.toml)
只增加 `starry-kernel/tlsf`，经内核 Cargo feature 转发到已有 `ax-alloc/tlsf`。
[ax-alloc/build.rs](../memory/ax-alloc/build.rs) 在两个 allocator feature 同时出现时选择 TLSF，
不改变默认配置、内存所有权、PTE 发布或调度规则。

假设是分配器内部工作量变化可以缩短编译。它不是“去掉全局锁”：
[tlsf_impl.rs](../memory/ax-alloc/src/tlsf_impl.rs) 也有全局锁，并分别更新字节数和用途统计，
可能更慢或增加碎片。它还没有实现 `alloc_dma32_pages` 和 `alloc_pages_at`，因此本轮仅验证
指定 LA QEMU/VirtIO 配置，不能据此推广到要求低地址 DMA 的板卡。
不实现保留现有成本；直接删 `heap_gate` 会破坏远程释放与 slab 回收协议；
本轮选择已有后端，避免在没有竞争证据时引入新的页缓存、锁或回收机制。

本次上游改动仅为 `os/StarryOS/kernel/Cargo.toml` 的默认关闭 feature 接缝，已登记台账。
选择器和候选构建使用既有实现，不修改系统调用的参数、权限、返回值或状态转换；
真实编译是否完成仍由官方脚本验证。回退只需继续使用原来的 build 配置；实验不写回基础磁盘。

### 6.3 运行与判定

[buildstorm-ab.py](scripts/buildstorm-ab.py) 的 `prepare_candidate()` 通过 `cargo xtask starry build`
构建候选，只替换冻结内核及对应符号，保留控制轮的镜像、固件、QEMU 和资源配置。
它要求源码已提交且工作树干净，记录 config、ELF 与镜像哈希。`validate_inputs()` 在运行前拒绝
不同镜像、QEMU、NUMA 节点、资源规格或相同内核，且重算输入文件哈希。

```sh
python3 venuos/scripts/buildstorm-ab.py --arch la64 \
  --control venuos/logs/windowed-20261118/prepared-la64 \
  --prepare-config venuos/configs/build-loongarch64-qemu-tlsf.toml \
  --output venuos/logs/allocator-ab-20261118/prepared-tlsf
python3 venuos/scripts/buildstorm-ab.py --arch la64 \
  --control venuos/logs/windowed-20261118/prepared-la64 \
  --candidate venuos/logs/allocator-ab-20261118/prepared-tlsf \
  --output venuos/logs/allocator-ab-20261118/timing --rounds 3
```

`run_batch()` 按 A1、B1、B2、A2、A3、B3 串行运行，减少总把候选放在较晚位置的顺序偏差。
每轮都从磁盘快照启动完整官方脚本，不启用 eBPF、原生流或 qperf；控制镜像虽有 Cargo shim，
未设置观测变量时它只 `exec` 原始 Cargo。各轮固定 12 vCPU、8 GiB，并核对实际物理 CPU 放置。
出现失败、超时或放置变化立即停止；只有六轮全部通过才生成 `comparison.json`，
报告各组原始值、最小值、最大值、中位数与候选相对变化，不把早先插桩轮作为控制。

候选若无稳定收益或失败则不切换默认配置；若有收益，再取得 RV 的同口径结果。
完整编译通过只证明此负载和资源条件下的行为，不等于所有 allocator 压力与系统调用均已验证。
四个主机测试覆盖污染输入的启动前拒绝、完整批次的中位数、失败停止和 CPU 放置变化拒绝，
不替代真实 QEMU。运行中的日志和冻结内核由既有备份进程持续推送到性能数据分支。

### 6.4 本轮验证与运行状态

源码 `88e2894` 已完成候选冻结；内核 ELF SHA-256 为
`fa8ad67b137a0c47bbc37623b8f8dfc5aaed79f078c40a043a592b80c3fea35b`。
`starryos.axks` 包含 TLSF 后端符号，未包含 buddy-slab 后端符号，确认 feature 实际生效。
控制输入使用 `c3bf612` 的冻结内核；两提交之间的 Rust 源码没有改动，构建相关差异仅为
Cargo feature 转发与候选配置。

`cargo xtask clippy --package starry-kernel` 完成四架构共 76 项检查，包含新增 `tlsf` 组合，
全部通过。LA 的 `cargo xtask starry test qemu --build-config ... --qemu-config ... --rootfs ... --fixed-elf ...`
使用冻结候选 ELF，在 12 vCPU、8 GiB、VirtIO PCI 和官方磁盘快照上运行真实验证：
官方 rustc/cargo 启动、编译验证程序、4 个线程各两轮分配 16 MiB、逐页写入并核对内容，
输出 `VENUOS_ALLOCATOR_SMOKE_PASS` 和 `VENUOS_ALLOCATOR_SMOKE_EXIT=0`；项目入口退出 0。
精确参数、验证程序和输出保存于本批次的 `qemu-smoke.toml` 与 `smoke.log`。

后台比较于 2026-11-18 21:58 +0800 启动，计划六次完整编译，
状态入口为 `logs/allocator-ab-20261118/timing/status.json`，进程与精确命令见 `launch.json`。
完成时由 `summarize()` 生成 `timing/comparison.json`；在该文件出现且状态为 complete 之前，
没有可报告的优化比例。当前验证不包含 RV 的 TLSF 运行，也不支持切换生产默认配置。


### 6.5 六轮结果与取舍

2026-11-19 后台批次正常完成，`timing/status.json` 为 complete，六轮官方编译均成功、退出 0、
无超时。复核六份 manifest 与 affinity 后，镜像/QEMU 哈希、12 vCPU、8 GiB、NUMA 节点及
物理 CPU 放置一致。六轮日志、资源记录、输入与结果共 34 个关键文件的 SHA-256 与已上传
备份清单一致，数据分支检查点为 `ba7b9f8c8f836f82e2d940330efbb81acd6bbae4`。

| 配置 | 第一轮 | 第二轮 | 第三轮 | 中位数 | 每轮 QEMU 峰值 RSS 的中位数 |
| --- | ---: | ---: | ---: | ---: | ---: |
| buddy-slab 控制 | 1415.05 s | 1395.12 s | 1400.53 s | 1400.53 s | 2.793 GiB |
| TLSF 候选 | 1404.16 s | 1417.96 s | 1454.62 s | 1417.96 s | 4.024 GiB |

TLSF 中位数增加 17.43 s（1.24%），没有测出加速；两组时间范围重叠，三次测量不足以宣称
统计显著退化。QEMU 峰值 RSS 中位数增加约 1.231 GiB（44.1%）；这是宿主进程驻留内存，
不能直接当作客户机分配器碎片量或客户机有效内存占用。
本轮不采用 TLSF 为默认，也不为该候选追加 RV 性能轮；实验配置保留用于复现。

本结果只否定“直接换用当前 TLSF 就能改善这项 LA 负载”的实验假设，不能排除分配器锁竞争，
因为两个后端都存在全局锁，而且同时改变了分配策略及内存使用。后续优先回到 BS-02，
区分匿名首次缺页、COW 与文件缺页，并测准备、提交、分配/清零和 TLB 子步骤。
在没有这些证据前，不将缺页栈占比直接归为某把锁的耗时，也不扩大到 fault-around 实现。

### 6.6 缺页提交与页缓存锁

继续对中、后段冻结 CPU 栈做离线归类，结果把调查范围收敛到提交阶段。
下表按栈中出现对应符号计数，同一样本可以落入多列；八帧截断、内联和 IRQ 机会采样使这些
数字不能作为各子步骤耗时分解，也不能根据未命中符号认定路径没有执行。

| 窗口 | 缺页路径样本 | 提交相关符号 | 内核 PI mutex park | 分配相关符号 | TLB 相关符号 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 30–60 s | 137 | 65 | 0 | 12 | 10 |
| 700–730 s | 693 | 382 | 106 | 35 | 28 |
| 1250–1280 s | 751 | 404 | 109 | 56 | 26 |

中、后段合计 215 个缺页样本经过 `pi_park_current_once`，其中 202 个含地址
`0xffffffff8083d0d8`。对原冻结 ELF 批量运行 `addr2line -a -C -f -i` 后，该地址展开为
`MappingOperation::with_current_page_backing` → `CowBackend::with_current_page_backing` →
`CachedFile::with_current_read_backing`，并与 `PiMutexAlgorithm::lock_contended` /
`wait_for_handoff` 同栈。解析记录及原始地址计数保存在
`logs/fault-analysis-20261119/inline-batch.txt` 与 `inline.json`；后者单地址解析出现 `.L0`，
完整内联归因以批量解析记录为依据。原报告只保留最内层函数名，因而将这一层显示为
`atomic_load`；`PiMutexAlgorithm::new` 也展开为 MM guard 的解锁路径，不能按名称误判为分配锁对象。

[CachedFile::with_current_read_backing](../fs/ax-fs-ng/src/file/cache/mapping.rs) 在第 72 行
取得每个文件共享的 `page_cache` mutex，持锁核对 backing、epoch、EOF 和失效状态，随后执行
PTE 发布闭包。[MmPin::resolve_page_fault_plan](../os/StarryOS/kernel/src/mm/aspace/lifecycle.rs)
在调用提交阶段时持有进程 MM mutex。因此，文件缓存锁上的等待可能延长 MM 临界区，
使同进程的其他缺页也等待；同一编译器文件的多个进程可能竞争同一个缓存锁。
这条等待传播链有源码和实际争用栈支持，但样本没有锁地址、持有者、睡眠区间或文件身份，
还不能量化其关键路径损失，更不能直接断言等待对象就是 rustc 的某个库文件。

下一项定向测量应优先记录 MM 锁及文件缓存锁的等待/持有时间、文件身份、缺页类型与重试次数，
在 30 秒窗口内聚合次数和直方图，而不导出每次加锁事件。需要把锁等待与持锁工作分开：
若 cache 等待高，追踪其持有者及锁内工作；若 MM 提交本身高，再评估批量 PTE/owner 提交。
现有 backing/EOF 校验与发布必须保持原子性，不能直接把 `publish()` 移出缓存锁。
LA 的 `update_mmu_cache()` 每次成功缺页会执行本地地址 TLB 失效，因此 `flush_tlb` 样本
也不能直接解释为远端 IPI 风暴。本轮只做离线分析，没有启动新计时或修改内核。

### 6.7 缺页定向测量

[缺页诊断 crate](probes/fault-metrics/src/lib.rs) 的 `measure_lock()` 在获取前、取得 guard 后与
释放前读取客户机单调时钟，在 guard 释放后聚合。文件缓存统计在原有 MM 锁内汇总，
其等待区间已经包含在 MM 提交持有时间内。各阶段的累计时间含调度延迟，且可跨并发任务重叠。
原生调度采样能发现锁等待栈，但缺少每次获取和释放的边界。这里使用调用点计时来获得这两个边界，
并保留原有 backing、epoch、EOF 验证和发布顺序。

[LA64 诊断配置](configs/build-loongarch64-qemu-fault-metrics.toml) 启用
`starry-kernel/venuos-fault-metrics`。初始用户命名空间的 `CAP_SYS_ADMIN` 可以写入
`/sys/kernel/debug/tracing/fault_metrics_window` 启动 1–60 秒窗口。窗口到期后
`fault_metrics_report` 提供本代的稳定文本。开始命令由控制锁串行化，热路径只访问固定容量分片，
分片内不执行 I/O 或分配。报告只接收在本代窗口内开始和结束且已聚合的记录。过期窗口可重启。

统计范围是整个客户机。缺页准备按私有匿名、文件、换入及其他类型计数，并标记原 PTE 是否存在。
已有 PTE 的分组包括但不限于 COW。报告另外计量重试和本地/远端 TLB 调用。
缓存发布按 `CachedFileIdentity` 聚合，身份在单轮有效。文件表满时合并到 `untracked`，
该部分仍参与全量直方图。当前没有路径名、互斥锁持有者或其他缓存调用点的持有分布。
百分位报告的是以 2 为底的纳秒桶范围。运行时开销需要单独对照，诊断轮用来判断机制。

[运行器](scripts/buildstorm-fault-metrics.py) 在客户机快照的 `/tmp` 安装 Cargo 包装器，
使用已冻结镜像的 Cargo shim 进入正式编译命令。包装器在 Cargo 启动时记录时钟，
后台等待指定秒数，再启用窗口。到期后将报告暂存到客户机，停止采集门控，编译结束后输出。主机端检查请求时间边界、等待与持有
次数配对、文件计数和总时延的守恒，并要求实际命中两层锁。

2026-11-19 的 4 秒 LA64 冒烟轮使用冻结内核 `132ef86` 和包装器 `d3e837e`。实际窗口起点距
包装器原点 0.026558 秒。报告记录 2,662 次 MM 规划锁、2,661 次 MM 提交锁及 1,394 次缓存
发布锁获取，识别 8 个缓存对象，文件归因表没有溢出。解析器拒绝了人工改坏文件计数和缺少报告
结束标记的两份输入。冒烟负载仅用于验证数据链路。

正式轮复用同一内核和磁盘快照，在官方计时 Cargo 启动约 700 秒后开启 30 秒窗口。

```sh
python3 venuos/scripts/buildstorm-fault-metrics.py \
  --prepared venuos/logs/fault-metrics-20261119/prepared \
  --output venuos/logs/fault-metrics-20261119/compile-700 \
  --start 700 --seconds 30
```

运行结果由批次目录内的 `status.json` 和 `fault-metrics.json` 记录。冒烟轮也可用相同入口，
将输出目录换成新目录并使用 `--smoke --start 0 --seconds 4`。

### 6.8 正式窗口结果

LA64 正式轮于 2026-11-19 完成，官方编译耗时 1505.75 秒，脚本退出 0，产物为
1,714,568 字节。实际窗口相对计时 Cargo 启动为 700.072071–730.072071 秒。
重新从串口解析所得结果与 `compile-700/fault-metrics.json` 一致。两层锁的等待和持有
次数配对、文件累计时间守恒均通过，25 个缓存对象全部归因，`untracked` 为零。
镜像与 QEMU 哈希和原冻结输入一致，12 vCPU 保持在同一批物理核。

| 阶段 | 次数 | 累计时间 | P50 桶 | P95 桶 | P99 桶 |
| --- | ---: | ---: | ---: | ---: | ---: |
| MM 规划锁等待 | 94,070 | 0.636 s | 2.0–4.1 µs | 4.1–8.2 µs | 16.4–32.8 µs |
| MM 提交锁等待 | 94,059 | 3.889 s | 0.5–1.0 µs | 1.0–2.0 µs | 2.10–4.19 ms |
| MM 提交锁持有 | 94,059 | 220.705 s | 2.10–4.19 ms | 4.19–8.39 ms | 4.19–8.39 ms |
| 文件缓存发布锁等待 | 60,498 | 102.796 s | 1.05–2.10 ms | 2.10–4.19 ms | 2.10–4.19 ms |
| 文件缓存发布锁持有 | 60,498 | 0.951 s | 8.2–16.4 µs | 16.4–32.8 µs | 16.4–32.8 µs |
| 文件缺页准备（PTE 缺失） | 63,077 | 114.227 s | 1.05–2.10 ms | 2.10–4.19 ms | 2.10–4.19 ms |

缓存对象 21 占 49,525 次发布锁获取（81.86%）和 102.786 秒等待（99.9905%）。
同一调用点上，对象 21 的平均等待为 2.075 ms，平均持有为 17.47 µs。
[发布路径](../fs/ax-fs-ng/src/file/cache/mapping.rs)记录了这一调用点的锁持有时间，
尚未测量该对象的其他缓存调用点或实际持有者。这组数据把主要等待指向单个对象，
接下来应先把 ID 21 映射到文件并追踪其锁持有者，特别是文件缺页准备期间的缓存访问。

私有匿名缺页准备累计约 1.016 秒，本地 TLB 与 shootdown 请求处理累计分别为 1.044 秒和
0.068 秒。完整缺页尝试记录 92,660 次处理成功、1,399 次重试（1.49%），失败为零。
各阶段要求自身边界落在窗口内，计数可因跨边界操作而不同。

[缺页提交路径](../os/StarryOS/kernel/src/mm/aspace/lifecycle.rs)在持有 MM 锁时进入缓存锁，
因此上述两项时延区间嵌套。窗口内多个任务的等待也可重叠。累计时延用于定位争用，
整轮加速幅度需要独立的无插桩对照，1505.75 秒只用于记录本次诊断轮的完成情况。

报告、原始串口日志、宿主资源记录、计分及运行清单等 8 个文件的 SHA-256
与远端备份检查点 `d1d1219a` 的清单一致（分支 `backup/performance-20261117`）。

### 6.9 页缓存持有点测量

第二轮在 `CachedFileShared::page_cache` 的统一入口覆盖阻塞获取及成功的 try-lock，
以缓存对象和源码调用点统计持有次数、累计时延、最大值及至少 1 ms 的区间数。
`CacheGuard` 在释放原 guard 前读取时钟，释放后写入固定容量分片。分片满时共享溢出行保留
总次数和时间，便于判断调用点归因是否完整。该诊断仍通过原有 feature 开启。

发布点同时记录 `Location` 的设备号和 inode。主机仅把属于客户机根设备的 inode 与冻结镜像
匹配。新建、已删除或重命名的文件可能无法在启动镜像中查到，别名也可能共用同一个 inode。
报告格式 2 增加这些字段并保留旧报告解析。调用点统计描述谁在执行锁内工作，
两个聚合表无法逐次关联等待与持有，也无法将持有区间分为执行、阻塞与被抢占时间。

首个 LA64 冒烟轮的路径解析通过，但 `Location::caller()` 位于闭包内，
全部持有记录折叠到探针代码。修复后在带 `#[track_caller]` 的函数体中取得调用位置。
`validate_holder_smoke()` 拒绝了首轮记录，并在最终 4 秒窗口通过。
最终报告含 99 条文件与调用点组合、11 个源码调用点，持有表无溢出。
例如 inode 780 对应 `/root/.cargo/bin/rustup`，该对象可区分映射发布、缺页读 pin、
填充准入等调用点。缓存对象编号按启动分配，冒烟文件身份不用于推断上一轮 ID 21 的路径。

LA64 构建与定向 Clippy 通过。宿主 `cargo xtask test --since 2545922` 仍在
`ax-fs-ng` 的根 ext4 扩容和 `ax-block` 的分区扩容失败。
隔离工作树在旧提交 `2545922` 上复现这两组失败，分别为相同的块数断言和缺少 `sfdisk`。

正式轮复用原镜像、QEMU 和 12 vCPU 固定绑核设置，窗口仍为 Cargo 启动后约 700–730 秒。
产物位于 `logs/fault-holders-20261119/compile-700/`，冻结内核为 `0909743`。

### 6.10 热点文件与持锁来源

LA64 正式轮耗时 1419.39 秒，官方编译成功，退出码 0，产物 1,714,568 字节。
实际采集窗口为计时 Cargo 启动后的 700.086115–730.086115 秒。
镜像、QEMU 与物理核放置和 §6.8 一致。重新解析串口并解析 inode 后，结果与
`compile-700/fault-metrics.json` 完全一致。发布等待覆盖 43 个缓存对象，无归因溢出。
持有表保存 1,466 条文件和调用点组合、20 个不同源码位置，另有 103,836 次进入溢出汇总。
这些溢出持有合计 64.716 ms，最大 0.802 ms，没有遗漏达到 1 ms 的已记录持有归因。

ID 21 在本轮对应根设备 64512、inode 51658，冻结镜像解析为
`/root/.rustup/toolchains/nightly-2026-05-28-loongarch64-unknown-linux-gnu/lib/librustc_driver-b9213969d7930b67.so`。
该对象的 53,056 次发布锁获取累计等待 101.662 秒，占全窗口发布等待 101.666 秒的 99.9957%，
平均等待 1.916 ms。全体发布等待至少 1.048576 ms 的记录有 53,023 次。
下表列出这个对象累计持有时间较大的调用点，最大值也包含持有期间的调度延迟。

| 持有点 | 次数 | 累计持有 | 最长持有 | 至少 1 ms |
| --- | ---: | ---: | ---: | ---: |
| [映射发布](../fs/ax-fs-ng/src/file/cache/mapping.rs#L89) | 53,056 | 824.153 ms | 0.436 ms | 0 |
| [读缺页 pin](../fs/ax-fs-ng/src/file/cache/mapping.rs#L22) | 55,194 | 257.916 ms | 0.311 ms | 0 |
| [解除缓存页 pin](../fs/ax-fs-ng/src/file/cache/mod.rs#L260) | 55,191 | 151.790 ms | 0.355 ms | 0 |
| [缓存命中复制](../fs/ax-fs-ng/src/file/cache/update.rs#L51) | 5,932 | 51.152 ms | 0.302 ms | 0 |
| [写回统计脏页](../fs/ax-fs-ng/src/file/cache/writeback/pages.rs#L38) | 7 | 14.553 ms | 2.349 ms | 7 |
| [写回筛选和登记](../fs/ax-fs-ng/src/file/cache/writeback/pages.rs#L46) | 7 | 13.853 ms | 2.232 ms | 7 |

该对象归因到的持有共 169,396 次、累计 1.313 秒。两处写回遍历贡献了全窗口
14 次至少 1 ms 的已记录持有，但各只出现 7 次。大量发布等待与这些区间的因果关系
仍需时间线证明。下一步优先关联锁排队、前一持有者解锁、交接唤醒和等待者重新运行，
检查短临界区的反复排队或交接后的调度延迟。单纯缩短写回扫描能否改善编译需要另测。
本轮 1419.39 秒是有插桩的诊断耗时，不能视为优化收益。

报告、串口、运行及宿主资源记录等 8 个关键文件已核对远端备份 `c85a49a` 的 SHA-256。

### 6.11 定向 PI 锁交接测量

本轮通过设备号和 inode 选择 `librustc_driver` 的同一把页缓存锁，使用 ax-task
已经分配的互斥锁代际识别其生命周期。保持原有 PI 状态转换和唤醒行为。
进入慢路径时取样，所有权释放为 ownerless 时在 wait lock 下记录时间，
成功领取时把时间交给当前等待令牌。等待者离开慢路径后才聚合。
未成功配对的慢获取保留单独分布，跨窗口记录沿用原报告边界规则。

完整样本的三个区间为慢路径入口到最终 ownerless 发布、ownerless 发布到 claim，
以及 claim 到慢路径返回。第二段包含获得运行机会和重试领取的延迟，尚未区分唤醒传播、
就绪队列和实际领取。慢路径样本包括同一把锁的其他阻塞获取调用点。
格式 3 的主机解析器核对三段样本数一致、累计时间与配对总时长完全相等。
诊断通过默认关闭的 feature 接入。正式轮只绑定设备 64512、inode 51658，旧格式 1 和 2 继续可读。

### 6.12 PI 并发短测

LA64 的 12 秒窗口并发运行 12 个 `rustc --version`，全部退出成功。
格式 3 报告已从串口重解析，三段次数及总时间与完整慢获取一致。
报告绑定根设备 64512、inode 51658，冻结镜像再次解析为
`librustc_driver-b9213969d7930b67.so`。共 5,497 次慢获取完整配对，167 次未配对。

| 完整配对阶段 | 累计时间 | 占完整慢路径时间 | P95 桶 |
| --- | ---: | ---: | ---: |
| 慢路径入口至本次 ownerless 发布 | 8.148 s | 90.04% | 2.10–4.19 ms |
| ownerless 发布至领取 | 0.855 s | 9.45% | 0.262–0.524 ms |
| 领取至慢路径返回 | 0.046 s | 0.51% | 8.2–16.4 µs |

完整样本累计 9.050 秒，未配对样本累计 4.438 ms。
主要等待发生在本次交接前，可能包含前序任务的持有和交接时间叠加。
该窗口用于验证真实竞争和确定正式轮的比较项，工作负载为并发启动编译器。

最终内核为 `104883c`，定向 Clippy 100 项通过，原有两版报告重放一致，
主机解析器也拒绝了人为篡改的分段总量。正式 BuildStorm 复用相同镜像、官方 QEMU 和
12 vCPU 固定放置，于 11:02 后台启动。第 700–730 秒收集同一 inode，
运行状态和结果置于 `logs/pi-handoff-20261119/compile-700/`。
