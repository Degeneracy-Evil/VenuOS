# 文件缺页发布开销调查

本轮从修正 LA64 STLBPS 参照后的阶段版本 `cc196f8` 出发，继续检查文件映射首次读。实验使用 `experiments/fault-publication/` 复用既有 16 MiB 文件专项及内容判定，两系统同架构使用日常调优 QEMU，固定十二核、8 GiB 和原物理核绑定。两次诊断与十八次无插桩运行全部通过；单 pin 内联使 LA64 私有 RW 首次读中位数降低 6.88%，完整测量周期降低 6.11%。RV64 相同首次读仅改善 2.73%，样本区间重叠，不宣称这项小差额已稳定。

## 1. 成本定位

`AddrSpace::apply_prepared_page_fault` 的单页路径在原 MM 事务内完成前像、PTE 和页面所有者发布。两个临时诊断窗口均运行于 RV64，继续使用已有有界窗口及聚合器；LA64 由单独的无插桩对照验证，不能把 RV64 的阶段毫秒数直接移给 LA64。诊断改动单独归档，不进入无插桩性能候选。

### 1.1 第一层诊断

4096 个私有 RW 文件页的首次读为 208.46 ms。该窗口有 4100 次成功 handled、无 retry 或 failure；额外四次不归入目标文件的 4096 页。目标文件的准备约 61.55 ms，前像约 7.70 ms，PTE apply 约 21.63 ms，slot 准备约 9.41 ms，slot apply 约 23.58 ms，commit 约 9.34 ms。计时器自身及聚合会增加开销，嵌套阶段不能相加为原生时间预算。

`FaultPteSnapshot::NotMapped` 不等于无 occupied descriptor，PROT_NONE 可保留物理页。即使优化空前像，也必须同时核对 occupied PTE、MappingSlot 与 swap，再保留原 VMA 根和 vm_stat。本轮第一层结果表明此前像只占较小部分，先继续细分准备及所有者发布，没有据此删除通用回滚。

### 1.2 下一层边界

`CowBackend::prepare_read_cache_page_window` 经缓存 pin、`FilePageDomain::reserve_page` 和 COW 弱身份登记取得页面。`apply_slot_publication` 再提交 rmap 和 provider publication。第二层窗口全部 4096 次目标页操作成功，无 retry 或 failure；首次读为 257.78 ms，包含更多插桩，不能同第一层的 208.46 ms 比较内核性能。

同一第二层窗口中，缓存取页为 16.56 ms，页面域 reserve 为 22.22 ms，COW 弱身份登记为 16.93 ms；slot apply 内的 rmap publication 为 11.80 ms，文件域 finish 为 8.28 ms。每阶段均为 4096 次。页面准备总体为 82.22 ms，slot apply 总体为 33.43 ms；子计时之外还包含诊断聚合、MM 注册 pin、domain 查找及锁和树操作，不能将差额认定为某一未计时函数的精确自耗时。

两窗口的 local TLB 阶段为 0.68／0.78 ms，remote TLB 均为零；MM plan 等待为 2.06／2.02 ms，MM apply 等待为 2.02／1.97 ms。它们支持优先检查当前已预热、单核新 MM 的逐页工作量，不把这条路径归成远程 shootdown 或长锁等待；不用于给完整编译的剩余失效成本分账。

## 2. 候选比较

本轮优先比较保持现有所有权与失效协议的局部改动。扩大邻页窗口虽可减少顺序读取的需求缺页，但既有稀疏专项已经证明工作放大，因此不直接把原只读窗口推广到所有可写 VMA。

### 2.1 单个待发布 pin

原 `FilePageEntry::Publishing` 为每次首次页面发布创建 `Vec<CachedPagePin>`，即使只有一个发布者也执行堆分配，最后一次 finish 或 cancel 再释放。候选仅改变私有存储表示：`PublicationPins::One` 内联保存单 pin，同一文件页出现多个在途发布者时再进入 `Many` 并使用原可增长 Vec。pin 数量、LIFO 消费、epoch、页面身份和持有期限均保持；不限制并发发布者数量。

增长失败必须保留原 pin 和 entry，新的 pin 按原错误路径退出。finish 与 cancel 仍只在原 page-index mutex 下取出一个 pin，转为 Published 后在锁外释放 pin；rmap、PTE、RSS、缓存 epoch 重验、远程确认与帧退休仍由原事务负责。此候选不引入新的同步原语、unsafe、公共接口或用户配置。

### 2.2 取舍与回退

保持 Vec 最简单，但继续承担单发布者的堆分配。只改 Vec 的初始容量可以减少一次分配的大小，不能省去分配与释放。通用 SmallVec 会增加依赖和额外接口，本次只需私有单 pin／多 pin 表示。内联会增大 BTreeMap entry，可能抵消收益，因此必须通过同工作量的无插桩比较决定保留；恢复原表示即可回退，无持久状态迁移。

## 3. 验证口径

本轮先复用已有完整功能证明，不增加只检查内联布局或构造后回读字段的测试。性能优化前后都应通过功能判定，旧实现的功能成功不写成错误修复的红灯。

### 3.1 功能证明

`independent_file_backends_share_page_object` 已覆盖两个后端同时保留同一页的 publication、两次 finish、最后所有者释放后的身份重建及单发布者 cancel；`evicting_file_page_rejects_publication_as_retry` 覆盖在途页面状态拒绝。真实用户态沿用 `test-private-cache-backing` 与 `mm-transition-safety`，检查私有写隔离、内容、权限、撤销及 fork；同时执行原所有权、失败回滚和 pending shootdown ktest。

### 3.2 性能证明

正式性能只使用无诊断内核，串行执行，按架构分别比较基线、候选与相同程序的 Linux。每次启动核对实际 QEMU、冻结内核、固件、12 核／8 GiB、Svvptc、绑核和 snapshot，保留全部原始样本。首次读、hot、map 和 unmap 分开报告，不能把专项收益换算成整编收益；本轮未取得新的 BuildStorm 成绩前不更新该成绩。

## 4. 原生对照

每架构的基线、候选和 Linux 各三次，十八次共 522 条阶段记录及 252 次驻留观测，全部内容和驻留判定通过。RV64 控制 ELF 为 `dfd70601eb053c22a90d14df5db3f21759f080c2f0fb5fe6d75cea7b5a60a73b`，与上一阶段完全相同；两候选均仅含单 pin 存储改动，没有临时计时器。

### 4.1 首次读

阶段使用相同固定工作量，表中的毫秒是三轮中位数。RO 与稀疏 RO 继续使用原邻页策略，本轮没有减少其推测发布页数。

| 条件 | RV64 基线 → 候选 / ms | RV64 改善 | LA64 基线 → 候选 / ms | LA64 改善 |
| --- | ---: | ---: | ---: | ---: |
| 私有 RW | 144.244 → 140.313 | 2.73% | 333.882 → 310.909 | 6.88% |
| 私有 RO | 90.641 → 85.250 | 5.95% | 122.543 → 120.637 | 1.55% |
| 共享 RO | 134.925 → 130.035 | 3.62% | 282.737 → 273.625 | 3.22% |
| 稀疏私有 RW | 4.782 → 4.579 | 4.24% | 9.972 → 9.631 | 3.42% |
| 稀疏私有 RO | 89.612 → 83.828 | 6.45% | 122.403 → 119.880 | 2.06% |

私有 RW 的 RV64 基线区间为 141.343–151.494 ms，候选为 139.261–142.952 ms，仍有重叠；LA64 基线为 318.030–336.247 ms，候选为 310.476–311.623 ms，区间分离。完整原值、宿主边界及各阶段见 [摘要](results/fault-publication-20261130/checks/summary.json)。结合已通过的功能回归，保留此次局部优化；两架构每项小差额并不因此都有稳定收益。

### 4.2 完整周期与余量

将每一轮同一映射的 map、first、hot、unmap 相加，再取中位数，私有 RW 为 RV64 176.837 → 172.953 ms、LA64 364.110 → 341.877 ms，分别少 2.20%／6.11%；其余六种周期的中位数也没有退化。该和只覆盖已计时阶段，不称作整个进程的墙钟时间。

同期 Linux 私有 RW 首次读中位数为 RV64 6.950 ms、LA64 2.459 ms，候选仍为其约 20.19／126.42 倍。稀疏 RO 的放大也保留，说明单 pin 分配只回收了小部分成本。不能把已优化片段当成全部逐页事务，或由此声称已经关闭整编差额。

基线三轮在内核改动之前完成，候选三轮在改动及重建之后完成，是按内核版本分组的专项筛选；没有把它描述成逐轮交错的源码 A/B。小差额仍可能含主机及布局变化，尤其 RV64 私有 RW 不作稳定性承诺。冻结 ELF 的 DWARF 核对显示，两架构 `CachedPagePin` 均为 32 B，`FilePageEntry` 从 40 B 增至 56 B，候选 `PublicationPins` 为 40 B，见 [类型布局记录](results/fault-publication-20261130/checks/type-layout.json)。因此候选用持久索引条目每个多 16 B，换取常见单发布者路径不再分配 pin Vec；BTreeMap 节点容量、分配器与大型文件集合的实际驻留增量仍未量化，也未测量它对 BuildStorm 的总体收益。

## 5. 回归与复现

功能回归与性能窗口分别执行。`functional.py` 使用原项目用例的 CMake 项目，以原 Werror 选项构建静态程序；四个 OS／ISA 条件使用各自 ISA 完全相同的程序字节，不把它们的运行跨度计入前述中位数。

### 5.1 已执行功能

RV64／LA64 的 Venuos 与 Linux 均通过原 `test-private-cache-backing`、`mm-transition-safety` 和 `syscall-test-exec-cache`，共十二次用例执行。覆盖私有写隔离、内核复制后的父子内容、跨核权限、不可访问页继承、mremap、截断／重新增长、部分 EOF 和共享／私有执行缓存更新；六十四页执行缓存均读到新代码返回值 99。LA64 此处使用追加同权限特征的配置，和单 pin 改动共同验证。

同一改动的内核 ktest 使用日常修复 QEMU、4 vCPU／512 MiB，RV64 通过 253 项、LA64 通过 256 项，均无失败或跳过。覆盖页面身份共享、evicting 拒绝、邻页取消保留其他发布者、保护失败回滚及部分大页拆分。`cargo xtask clippy --package starry-kernel` 的 168 项检查全部通过；实际命令、QEMU SHA 与汇总见 [最终验证](results/fault-publication-20261130/checks/final-validation.json)。

### 5.2 执行入口

`run.py::freeze` 在成功构建退出后冻结 ELF、BIN、AXBT、AXKS 及固件，并核对符号归档。`matrix.py` 在每台 VM 前确认 Rust 差异不变；`analyze.py` 核对实际二进制、参数、绑定、退出及全部内容。大镜像与内核位于本机 `venuos/logs/fault-publication-20261130/`，归档不包含这些大文件，移机须按 manifest 恢复。

```bash
. venuos/env.sh
python3 venuos/experiments/fault-publication/matrix.py --output <准备好的基线目录> --include-linux
python3 venuos/experiments/fault-publication/matrix.py --output <准备好的候选目录>
python3 venuos/experiments/fault-publication/analyze.py --output venuos/logs/fault-publication-20261130
```

两个诊断基于阶段提交 `cc196f8` 分别应用归档中的 `detail-v1.patch`、`detail-v2.patch`；正式候选基于同一阶段应用 `pin-candidate-formatted.patch`。准备、冻结和实际调用顺序由归档 `pipeline.py`、manifest 和命令记录保存。历史冻结配置和结果不改写，本轮不处理之前单独记录的 rustc SIGBUS。

## 6. 语义范围

本次只改变文件缺页 publication pin 的私有表示，并为 LA64 增加已有同权限保护特征的可选构建配置。以下对照限定于已追踪及直接运行的路径；不将它扩展为全部 mmap 标志、权限错误顺序、并发截断或全部系统调用 ABI 的兼容认证。RV64 与 LA64 均使用 asm-generic 编号，见 [Linux 6.12.116 编号表](https://github.com/gregkh/linux/blob/v6.12.116/include/uapi/asm-generic/unistd.h)。

### 6.1 系统调用对照

Linux 基准与实际运行内核同为 6.12.116；不同映射类型保持分行，以便区分 COW、邻页与文件后端。FilePageDomain 按共享文件身份维持页面，MappingSlot 和保护事务属于进程 MM；没有新增线程局部缓存或全局权限状态。

| 系统调用/编号 | Linux 基准与稳定链接 | Linux 可观察语义 | StarryOS 入口与调用链 | 实现结论 | 测试与证据 |
| --- | --- | --- | --- | --- | --- |
| mmap/222，RV64、LA64；私有 RW 文件首次读与私有写 | [6.12.116 memory.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/memory.c) | 读文件内容，私有写隔离，不修改原文件 | sys_mmap → Backend::new_cow → 进程 MmPin 缺页 → CowBackend::prepare_read_cache_page_window → 共享 FilePageDomain::reserve_page → 进程 apply_prepared_page_fault／MappingSlot → finish_publication | 正确 | 两架构原生内容与驻留检查；相同静态 private-cache 用例在两系统通过隔离、内核复制、COW、重新映射及 EOF 检查 |
| mmap/222，RV64、LA64；私有 RO 文件读取与邻页准备 | [6.12.116 memory.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/memory.c) | 只读映射读取文件正确，邻页准备不改变内容 | sys_mmap → Backend::new_cow → MmPin → AddrSpace::fault_around_window → prepare_read_batch／apply_read_batch → FilePageDomain pin；页面槽位归进程 MM | 正确 | 两架构密集／稀疏读取及驻留检查；private-cache 只读视图与截断重新增长；邻页取消的内核功能回归 |
| mmap/222，RV64、LA64；共享只读及执行缓存重新读取 | [6.12.116 filemap.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/filemap.c) | 映射读到文件内容；文件更新后重新映射能读取新内容 | sys_mmap → Backend::new_file → FileBackend::prepare_fault → 共享 FilePageDomain → 进程 apply_prepared_page_fault／MappingSlot；finish 释放临时 pin | 正确 | 两架构共享只读专项；两系统 exec-cache 的共享／私有 64 页映射在 pwrite 后重新映射均返回 99；不声称覆盖同时写者与读者竞争 |
| mprotect/226，LA64；已验证完整覆盖的普通匿名同权限请求 | [6.12.116 mprotect.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/mprotect.c#L565-L583) | 通过权限门禁后，相同 flags 可直接成功且内容不变 | sys_mprotect → 当前进程 MM 锁 → protect_with_reported_flags → 区域／权限上限／VMA 覆盖／实际及报告权限证明 → 无 repair、无 pending 时返回 | 正确 | 九次 CPU/MM 运行，1024 次循环保持内容；新配置的跨核保护与私有 COW 用例通过；快捷路径不修改 COW PTE |
| mprotect/226，LA64；真实 R/RW 切换 | [6.12.116 mprotect.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/mprotect.c) | 权限变化对其他线程生效，撤销必须阻止不合法访问 | sys_mprotect → 进程 protect_with_reported_flags → 原保护事务／PTE 更新／TLB 提交；同权限分支不命中 | 正确 | CPU/MM 三种范围及跨核内容判定；mm-transition-safety 真实 CPU 0／1 撤销、恢复、阻塞与内核复制功能通过；性能仍有差距 |

表内“正确”仅针对该行明确描述的成功与状态行为。RO 拒写、任意组合标志或所有错误码的完整顺序不由这次优化重新认证；文件异常发布、pending、回滚等不变量另由内核组件测试证明，不用组件测试替代用户态系统调用结果。

### 6.2 后续定位

源码核对表明，`CowBackend::prepare_read_cache_page_window` 已在后端 `cache_domain` 中保存 FilePageDomain，因此 `get_or_create` 的全局域清理不是每页必经工作。每页仍有 MM pin 查询、后端域引用读取、缓存取页、页面索引 reserve 与 COW 弱身份登记；owner apply 还要提交 rmap 和完成 provider publication。不能仅从全局函数中看到一次 `retain` 就认定它解释全部首次读差额。

文件专项的下一步应把 prepare 与 owner apply 中未计时的具体树操作、身份分配、MM pin 登记和 rmap 路径继续拆开，并通过同工作量、无插桩的架构内对照筛选。当前两个 RV64 窗口没有远程 TLB 阶段、锁等待也较小，尚无证据支持直接删除锁或 SFENCE。真实 mprotect 应使用独立权限专项细分事务遍历与失效，再检查哪些调用在架构后端放大，避免把同权限快捷路径的大收益误作真实保护开销的解释。
