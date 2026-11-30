# 缺页邻页的 MM 身份复用

## 1. 重复查询

完整 BuildStorm 采样中，`MM_REGISTRY` 的竞争子树占 LA64 内核样本的 3.92%，RV64 为
0.11%。这些比例不是任务耗时。LA64 注册表加锁样本中，877 / 1069 个经过
`AddrSpace::prepare_pinned_fault()`：调用方已经持有 `MmPin`，邻页仍按
`AddressSpaceId` 重新查询全局注册表。原始统计见
[检查记录](logs/lock-handoff-audit-20261123/audit.json)。

### 1.1 首轮范围

首轮只消除可选缓存邻页准备的重复身份解析，同时覆盖逐页和批量 fault-around。
普通必需页、按 ID 查找的反向映射端点、注册表锁类型与 PI mutex 算法保持原有实现。
这是内存生命周期路径的局部性能实验；合入前仍需内存管理领域审查。

### 1.2 方案取舍

保持现状会让最多七个邻页分别串行进入全局注册表；直接共享已有 pin 又会跳过
`Retiring` 的新准入检查。修改注册表为读写锁或分片会扩大同步边界，因此首轮复用
已有 `MmPin` 的身份，再通过 `MmInner::try_pin()` 重新申请短期 pin。
每个邻页少一次注册表加锁、`Weak` 复制与升级及临时 `Arc` 释放；准备期 pin 的
取得和释放仍然成对。一扇窗口最多七个邻页，因此最多免除七次全局注册表访问。

## 2. 生命周期边界

`MmInner` 继续独占生命周期状态与 `kernel_pins` 记账。新增的
`MmPin::repin_for_rmap()` 只免除注册表解析，仍在 `lifecycle_gate` 内检查 `Live`、
计数溢出并增加 pin；失败仍作为 `ResourceBusy` 取消可选页准备。已有 pin 使对应
MM 在这次调用期间无法完成回收，不引入裸指针、长期强引用或新的登记表。

### 2.1 准备流程

`MmPin::prepare_pinned_fault()` 使用调用方借用的 MM pin，并核对规划中的
`space_id`。后端只能为这个 MM 申请准备期 pin，页缓存 epoch 与 PTE 预像仍由普通
提交事务重新验证。

```mermaid
flowchart LR
    A[已有 MmPin 与邻页计划] --> B{MM 身份相同}
    B -->|否| C[取消准备]
    B -->|是| D{生命周期门内仍为 Live}
    D -->|否或溢出| C
    D -->|是| E[短期 pin 与缓存页准备]
    E --> F[原有提交或取消事务]
```

生命周期状态在重新申请后可以进入 `Retiring`；这与旧路径取得短期 pin 后发生退役
相同。既有提交、回滚和 pin 析构规则继续决定进展及最终回收，不因身份复用而更新
VMA epoch 或承诺缓存页仍然有效。

### 2.2 验证边界

增强既有邻页取消测试，使已知 MM 的邻页准备在全局注册表不可重入时仍完成；原实现
会再次取得同一互斥锁而失败。复用既有退役续执行测试，证明已有 pin 允许续执行，
但不能据此为退役 MM 重新申请反向映射 pin。测试须通过真实 kernel axtest 入口执行。

## 3. 实验记录

验证先确认取消、退役与文件映射生命周期，再比较完整编译耗时。任务耗时与内核
CPU 样本承担不同证据，不能将火焰图中的比例解释为锁阻塞时间。

### 3.1 功能验证

项目格式化和定向 Clippy 已通过，`starry-kernel` 共 88 / 88 项检查。
内核测试使用 `cargo xtask ktest qemu -p starry-kernel`，同时启用
`venuos-fault-around-batch,venuos-fault-metrics`；LA64 为 251 / 251，RV64 为
248 / 248，两个增强用例均实际执行。仅加回归约束的旧实现在 RV64 上以退出码 1
失败，保存的 ELF 与调用栈确认它从邻页准备再次进入 `registered_mm()`，触发互斥锁
重复取得检查。日志保存在 [实验目录](logs/mm-registry-20261123/)。

同一 `venuos/tests/fault-batch/main.c` 通过任务工具在双架构运行，均输出
`FAULT_BATCH_PASSED`，覆盖私有页、EOF、COW、重新缺页、移动、截断、exec 和退出。
其源码与已在 Linux 6.12.116 双架构通过的夹具 SHA-256 相同，本轮未重跑 Linux。
系统调用结论仅限这些已执行场景，不扩展为全部参数和并发组合均兼容。
RV64 的非批量配置 `build-riscv64-qemu-fault-around.toml` 也已通过
`cargo xtask starry build`，逐页与批量调用方均完成迁移。

### 3.2 配对计时

旧版复用 `9bcd2dfb` 的冻结内核，新版使用 `7e5d469`。两者的镜像字节、构建配置、
QEMU 10.0.2、8 GiB 与组内物理 CPU 完全相同；LA64 为 12 vCPU，RV64 为 8 vCPU。
每架构三组，第 2 组反转运行顺序。正式计时不加载采样插件，启动前检查宿主页缓存为零。
12 次完整官方编译均成功。

| 架构 | 旧版三次 / 秒 | 新版三次 / 秒 | 旧版中位数 / 秒 | 新版中位数 / 秒 | 中位数耗时减少 |
| --- | --- | --- | --- | --- | --- |
| LA64 | 795.26, 805.76, 802.12 | 782.70, 778.32, 790.47 | 802.12 | 782.70 | 2.42% |
| RV64 | 992.84, 986.20, 978.30 | 973.84, 978.54, 980.31 | 986.20 | 978.54 | 0.78% |

LA64 三组分别减少 1.58%、3.41%、1.45%；RV64 两组减少 1.91%、0.78%，另一组增加
0.21%。因此 LA64 三组方向一致，RV64 只记录小幅中位数改善，不宣称稳定整体加速。
逐组数据见 [计时汇总](logs/mm-registry-20261123/timing-summary.json)，不可用旧批次的
Linux 中位数直接归因本次改动的收益。

### 3.3 独立采样

完整任务另用 QEMU 11.1.1、全局内核 19 Hz、256 帧上限、队列 4096 和回调步长
256 采集。旧图复用上一轮 `9bcd2dfb` 的同源内核记录，新图来自 `7e5d469`；两者
镜像字节、采样插件、QEMU 和 CPU 位置一致。采样不属于三组配对计时，插件下的
耗时变化不用于推断正式收益。`timed-inline/stack.folded` 使用同一分类规则统计
编译段子树，数值均为内核样本，不能解释为阻塞时长。

| 架构 | 编译段样本：旧 → 新 | 注册表加锁：旧 → 新 | 其中竞争子树：旧 → 新 | 邻页准备中的注册表加锁：旧 → 新 |
| --- | --- | --- | --- | --- |
| LA64 | 26166 → 22659 | 1069 / 4.085% → 2 / 0.009% | 1025 / 3.917% → 0 | 877 → 0 |
| RV64 | 32763 → 33331 | 80 / 0.244% → 10 / 0.030% | 36 / 0.110% → 1 / 0.003% | 67 → 0 |

新版仍采到 LA64 788、RV64 1348 个邻页准备子树样本，未采到该注册表路径并非整个
邻页准备没有运行。消除访问的直接依据仍是代码调用链与确定性回归，零样本只作
交叉验证；必需页和仅持 ID 的反向映射入口仍可查询注册表。本任务中新版注册表已
不再构成可见热点，剩余竞争样本主要位于 `AddrSpace`，占 LA64 / RV64 内核样本的
7.322% / 3.543%，不能据此宣称全部 MM 锁竞争已解决。

双架构丢样、采样失败、坏记录和深度上限截断均为零。新版仅叶帧样本分别为
74 / 22659（0.327%）和 154 / 33331（0.462%），仍存在少量无法归属完整调用链的
样本。区间按宿主接收 `BUILDSTORM_BEGIN` 与完成标记的时间近似划分，完整记录严格
分解为编译段与非计时段。含内联帧图用于源码归属，图中层数不等于真实函数调用数。

[新旧火焰图对照页](logs/mm-registry-20261123/comparison.html) 包含双架构、四种区间
视图和逐组计时；SVG 副本只开启响应式绘制，原始样本和图形数据保持一致。
[审计记录](logs/mm-registry-20261123/audit.json) 核对每次运行的内核 SHA、镜像、
实际绑核、冷缓存状态、输出产物、采样参数、记录分区和验证后的源码哈希。

## 4. 系统调用边界

本轮只复用可选只读邻页准备中的 MM 身份。下表逐入口限定映射生命周期的核对场景，
`正确` 仅指所列场景；不把成功预映射或通用用户指针缺页外推为整个系统调用的兼容保证。
Linux 源码基准为本机保留的 6.12.116，夹具内容与上一轮 Linux 双架构执行完全相同。

| 系统调用/编号 | Linux 基准与稳定链接 | Linux 可观察语义 | StarryOS 入口与调用链 | 实现结论 | 测试与证据 |
| --- | --- | --- | --- | --- | --- |
| mmap(私有文件) / LA64=222,RV64=222 | [v6.12.116 filemap.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/filemap.c) | 私有只读页、部分 EOF 零尾，写入经 COW | `sys_mmap → handle_user_page_fault → MmPin::resolve_page_fault_around → prepare_read_batch → prepare_pinned_fault → CowBackend`；MM 与缓存页 | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
| munmap / LA64=215,RV64=215 | [v6.12.116 mmap.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/mmap.c) | 解除已映射区间并释放映射资源 | `sys_munmap → MM unmap → MappingSlot retire → 缓存 pin/TLB 回执` | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
| mprotect / LA64=226,RV64=226 | [v6.12.116 mprotect.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/mprotect.c) | 私有映射加写后 COW，恢复只读 | `sys_mprotect → MM protection transaction → CowBackend/PTE` | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
| mremap(FIXED+MAYMOVE) / LA64=216,RV64=216 | [v6.12.116 mremap.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/mremap.c) | 等长移动映射，目标内容保持 | `sys_mremap → MM move transaction → MappingSlot/rmap` | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
| madvise(DONTNEED) / LA64=233,RV64=233 | [v6.12.116 madvise.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/madvise.c) | 丢弃私有修改，后续读取恢复文件内容 | `sys_madvise → MM advice → CowBackend retire/refault → CachedFile` | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
| mincore / LA64=232,RV64=232 | [v6.12.116 mincore.c](https://github.com/gregkh/linux/blob/v6.12.116/mm/mincore.c) | 每个实际基页输出一个驻留位 | `sys_mincore → MM resident/cache observation → CachedFile` | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
| truncate / LA64=45,RV64=45 | [v6.12.116 open.c](https://github.com/gregkh/linux/blob/v6.12.116/fs/open.c) | 路径缩短文件，后续越 EOF 访问 SIGBUS | `sys_truncate → resolve/permission → File.set_len → CachedFile → MM endpoint` | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
| ftruncate / LA64=46,RV64=46 | [v6.12.116 open.c](https://github.com/gregkh/linux/blob/v6.12.116/fs/open.c) | fd 缩短/增长，失效旧页，增长区间补零 | `sys_ftruncate → File.access(WRITE).set_len → CachedFile resize → MM` | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
| clone(SIGCHLD) / LA64=220,RV64=220 | [v6.12.116 fork.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/fork.c) | 独立子 MM 的私有修改不污染父进程 | `sys_clone → clone MM → CowBackend/MappingSlot → 缓存 backing` | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
| clone3(flags=0) / LA64=435,RV64=435 | [v6.12.116 fork.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/fork.c) | clone_args 指定 SIGCHLD，创建独立 MM | `sys_clone3 → clone_args → clone MM → CowBackend` | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
| execve / LA64=221,RV64=221 | [v6.12.116 exec.c](https://github.com/gregkh/linux/blob/v6.12.116/fs/exec.c) | 加载新执行映像，退役旧 MM 与文件映射 | `sys_execve → ELF loader → cached read → MM replacement/retire` | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
| execveat(flags=0) / LA64=281,RV64=281 | [v6.12.116 exec.c](https://github.com/gregkh/linux/blob/v6.12.116/fs/exec.c) | AT_FDCWD、普通路径执行并替换 MM | `sys_execveat → 路径/flags → exec loader → MM replacement` | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
| exit / LA64=93,RV64=93 | [v6.12.116 exit.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/exit.c) | 子任务退出，最终 MM 释放文件映射 | `sys_exit → do_exit → MM lifecycle → MappingSlot/pin retire` | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
| exit_group(单线程组) / LA64=94,RV64=94 | [v6.12.116 exit.c](https://github.com/gregkh/linux/blob/v6.12.116/kernel/exit.c) | 终止单线程组并释放最终 MM | `sys_exit_group → group exit → MM lifecycle` | 正确 | 本轮 LA64/RV64 直接 ABI 通过；Linux 6.12.116 同源夹具复用既有通过记录。 |
