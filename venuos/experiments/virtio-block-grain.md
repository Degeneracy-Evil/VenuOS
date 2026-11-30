# VirtIO 块请求粒度实验

## 1. 问题与边界

本实验针对 BuildStorm 全程平均 512 B、LA64/RV64 约 144 万/184 万次读写的现状，验证更大请求能否减少拆分、完成通知和软件排队成本。前置调查见 [优化记录](../BUILDSTORM-OPTIMIZATION.md) 第 6.61、6.66 节。实现尚属实验，不包含合并或发布；驱动与 DMA 路径在合入前仍需领域审查。

### 1.1 既有机制

[`VirtioBlockController::advance()`](../../drivers/ax-driver/src/virtio/block.rs) 使用 `QueueLimits::simple()`，同时限制每请求块数为 1、DMA segment 为 512 B。上层 [`TransferPlanner`](../../drivers/interface/rdif-block/src/planner.rs) 已能按块数、segment 与运行时约束拆分请求，复用此机制即可。`RawBlock::submit()` 已用一个连续数据描述符表达任意有效长度，读写请求仍只有 header、data、response 三段。

仓库中的请求规划与 DMA 校验已有等价基础能力，选择扩展现有 VirtIO 接缝。该文件最近的相关历史为 `c60f762` 的 PCI transport 接入，未实现请求长度扩展。2026-11-22 使用上游开放 PR 的 `max_blocks_per_request` 精确检索未得到结果；这只是限定符号的重复检查，不代表完整排除其他术语下的在途工作。

### 1.2 替代方案

保持现状不能减少请求次数；只提高块数仍受 512 B DMA segment 限制。新增多在途、多队列或 scatter/gather 涉及完成关联、取消和所有权扩展，超出首轮验证所需。选择在既有单请求所有权下，把块数和 DMA segment 的共同上限提高到 64 KiB，再依据设备能力收紧，不新建请求规划器或队列状态表。

## 2. 设备与所有权

硬件能力来自协商后的配置，调度策略来自本驱动的有界上限，二者由 `RawBlock` 保存为同一有效传输长度。规范依据为 [VirtIO 1.2 §5.2.3–5.2.6](https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html)：协议的 sector 单位为 512 B，`SIZE_MAX` 描述单个数据 segment 的最大长度，配置字段仅在对应 feature 协商后读取。

### 2.1 有效上限

协商 `VIRTIO_BLK_F_SIZE_MAX`；未协商时采用 64 KiB 策略上限。已协商时取设备限制与 64 KiB 的较小值，再向下对齐到 512 B；不足一个扇区时拒绝初始化。队列同时公布相符的 `max_blocks_per_request` 和 `dma.constraints().max_segment_size`，保留 DMA 地址掩码、对齐、一致性与边界约束。

单请求在途数、提交批量、数据 segment 数仍为 1。DMA 由现有 `CpuDmaBuffer → PreparedDma → InFlightDma → CompletedDma` 转移；任务独占队列，中断只确认并发布事件。完成时消费匹配 used token 后归还缓冲区，复位不确定时继续隔离内存。Flush 仍独立请求、无数据且 sector 为零，不改变持久化或请求顺序保证。

### 2.2 安全与回滚

64 KiB 不增加描述符数量，不改变裸指针来源、连续分配、缓存同步方向、完成配对或析构责任。更大的数据长度仍须通过 `validate_owned_request()` 与 DMA 范围检查后才能发布；不能通过放宽公共校验绕过限制。配置读取与长度验证发生在建立队列和 `DRIVER_OK` 之前。无磁盘格式迁移，回滚使用冻结的 control 内核并撤销本次请求上限及对应测试改动。

## 3. 验证与决策

正确性使用已有真实设备测试，性能使用固定官方镜像的无探针对照，辅助请求统计与计时分开。日志放在 [block-grain-20261122](../logs/block-grain-20261122/)，最终结果回填优化记录。

### 3.1 功能证明

增强 [`virtio-block-lifecycle`](../../test-suit/arceos/rust/src/virtio_block_lifecycle/mod.rs)：从公开队列接口写入、Flush、读回 63.5 KiB，各扇区内容不同，检查真实 IRQ 完成与全范围字节一致。通过既有 transport 故障夹具向正常设备提供非扇区对齐 `SIZE_MAX=65535`，验证 65024 B 可提交、65536 B 在发布前被拒且请求留在调用方；其余复位设备不注入该能力，继续验证默认上限下的完成或隔离。实际地址、队列和 I/O 仍由 QEMU 设备处理，不以替身模拟数据读写。

此测试在旧单扇区实现上必须因 65024 B 请求未被接受而失败。恢复错误限制的相同测试必须失败；临时禁用 SIZE_MAX 协商时也必须因错误接受超限请求而失败；新实现必须读回全部数据，并继续通过方向拒绝、Flush header、协商拒绝、延迟复位、拒绝复位与重复关闭验证。执行入口为 `cargo xtask arceos test qemu --arch aarch64 --test-group rust --test-case virtio-block-lifecycle`。

### 3.2 性能证明

control 与 candidate 都保留当前文件缺页批次及用户已有的 TLB 同步修复，采用相同无 metrics 配置构建，冻结精确内核、源码补丁、QEMU 和镜像哈希。两架构均维持官方 QEMU 10.0.2 MTTCG、12/8 vCPU、8 GiB、物理核隔离与 SMT 保留；同一架构三个独立配对，按 control/candidate、candidate/control、control/candidate 顺序执行，每轮独立启动客户机并控制宿主镜像缓存条件。

保留条件是功能验证通过、三次官方脚本均成功且中位耗时有改善；同时核对产物大小、请求数、平均请求长度与尾延迟。诊断采样不能用于加速比。若出现失败或不稳定退化，保存失败与输入，缩小请求上限或回退实验；不通过修改官方任务、计时或 flush 语义制造收益。
