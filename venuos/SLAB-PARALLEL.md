# Slab 所有者锁实验

## 1. 字节分配的并行边界

BuildStorm 的内核采样包含分配器及其抢占守卫开销。现有 `ax-alloc::GlobalAllocator::heap_gate`
把各 CPU 的字节分配和释放串行化；本实验让不同 slab 所有者独立执行，继续保护远程释放和回收。
默认关闭的 `venuos-parallel-slab` 只改变 buddy-slab 路径，TLSF、页分配与公开分配接口不变。

### 1.1 现有所有权

`PercpuSlab::inner` 保护所有者的位图、链表和 remote drain。
默认 `SlabTrait::dealloc_remote` 在 CAS 发布之后仍访问 header 和发布 hint，
因此不能直接删掉 `heap_gate`：所有者可能立即 drain、回收 slab，再与发布者后续访问竞争。
活对象尚未发布到 remote 链表时，其已分配位防止 slab 变空；这允许发布者先取得 owner 锁。

### 1.2 替代方案

原全局门作为默认和对照。只移除门不安全，换用 TLSF 的既有 LA 实验没有测出收益。
新建 allocator 或 RCU 回收会增加所有权与维护成本。本实验扩展现有所有者锁临界区，
不增加另一份 CPU 表、分配索引或 slab 退休队列。

## 2. 发布与回收协议

`SlabPool::dealloc` 在远程分支取得 owner 的 `inner` 锁，再用分配时的 Layout 确定
size class 和精确 slab base，调用现有 `SlabPageHeader::remote_free` 并完成 hint 发布。
不新增公共接口，也不在未知对象边界向后扫描 header；live object、准确 Layout 与 owner
匹配继续由分配/释放调用链保证。

### 2.1 临界区

候选字节分配和释放使用 `PreemptIrqSaveGuard` 排除迁移、IRQ 重入。所有者的 alloc、add_slab、
local free、drain 仍使用同一把 `inner` 锁；remote free 新增取得该锁。
CAS 完成到发布 hint 期间，owner 不能回收 slab。之后即使 owner 立即回收，publisher 已不再触碰 header。
不同所有者可以并行。大块分配与 slab 补页仍由内部 buddy 锁管理。

### 2.2 锁顺序与失败

byte alloc 在 `inner` 调用返回后才取得 buddy 补页锁；得到页面后释放 buddy 锁再进入 `add_slab`。
local free 退出 `inner` 临界区后才向 buddy 交还空 slab。remote free 只取得目标 owner 的锁，
不嵌套当前 CPU 的 slab 锁或 buddy 锁，因此不建立 owner A 到 owner B 的锁环。
`heap_gate` 继续串行化区域注册，buddy 自身的锁串行化区域元数据与页操作。
回收重试在一次分配尝试的上下文守卫释放后进行，错误不发布对象。

## 3. 验证与撤回

这是并发所有权与 unsafe 排他范围的高风险实验，合入前仍需要独立领域审查。
本分支不执行合并。没有测出收益或发现进展/数据回归时撤回特性与实现。

### 3.1 功能证明

增强现有 ArceOS `memtest::test_cross_cpu_free`，在远端释放原对象时让 owner 同时分配、校验和回收
相同 size classes，并继续验证所有原对象的模式与后续回收。它验证真实 SMP 装配和内存完整性，
不冒充错误实现必然失败的概率竞态复现。并行分配、对齐、超大请求拒绝及恢复复用原用例。
同时检查受影响包 Clippy、实际 MM ktest 和两架构关键运行；性能只用未插桩完整 BuildStorm 判定。

### 3.2 配置选择

竞赛配置位于 `venuos/configs/`，保持官方 CPU、内存和镜像口径。
取消 `venuos-parallel-slab` 即恢复原全局门，没有持久数据迁移。远程路径不增加日志或分配。

RV64/LA64 的实际 SMP4 memtest 均通过，分别记录在 `memtest-round14-rv64.log` 与
`memtest-round14-la64.log`；启动日志确认 buddy-slab 后端，实际构建参数包含候选特性。
`ktest-round14-rv64.log` 的 250 项通过；测试只作为真实装配与完整性证据，不宣称竞态必然复现。
