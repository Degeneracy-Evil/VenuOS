# qperf 回调开销调优记录

## 1. 筛选机制

`Profiler::sample` 原先在每个选中 TB 上进入宿主回调，再判断时间是否到达。降低 `freq` 不减少这部分工作；
1 Hz 与 19 Hz 短测几乎等时。本次由 `ExecutionGate` 使用 QEMU v11.1.1 scoreboard 在执行代码中计数，
每个 vCPU 达到 `callback_stride` 才调用采样器，默认 256；时间限频使用原子 deadline。

### 1.1 生命周期与统计

`Runtime` 和每个 `SampleSite` 共享拥有 scoreboard，不保留会随 QEMU 扩容失效的槽位指针；
`on_flush` 只释放旧翻译点，`on_exit` 停止执行后求和并回收。summary 增加 `eligible_executions`、
`exec_callbacks`、`callback_stride`，使筛选是否生效可以核对。样本布局仍为 v3。

### 1.2 采样偏差

`callback_stride=1` 保留逐次回调对照。默认策略仍以宿主时间限频，执行筛选会推迟采样机会，
不能解释成严格等间隔 CPU 时间采样。此插件适合定向栈诊断；计分轮仍应关闭插件。

## 2. 验证证据

`tests/qemu_sample.py` 在真实 QEMU Linux-user 多线程负载上验证 TB/指令、leaf/FP、门限 1/256。
八组均有有效样本、零丢失、零读取错误，FP 能解析真实调用者；新断言在旧插件上因缺少回调统计而失败。

### 2.1 动态计数

最终单计数器实现的 TB 模式约 4,043,866 次选中执行，门限 256 时仅 15,796 次回调；
指令模式 36,173,505 次执行对应 141,302 次回调。门限 1 的回调数等于执行数。
`cargo xtask clippy --package qperf` 及项目格式化已通过，原始验证见备份分支 `validation/venuos-qperf-gate-final-*.log`。

### 2.2 短窗口成本

`qperf-cost.py` 使用同一冻结内核、镜像、QEMU 11.1.1 和 32 线程/32,000 syscall 自检，
每批含前后无插件对照。以下是单次筛查，不是 BuildStorm 三轮中位数。

| 插件 | 无插件前/后 | FP 19 Hz | FP 1 Hz | leaf 19 Hz |
| --- | --- | --- | --- | --- |
| 原实现 | 7.976 / 7.833 s | 58.944 s | 59.109 s | 60.094 s |
| 最终默认门限 256 | 8.135 / 7.643 s | 15.529 s | 15.581 s | 14.620 s |

最终 FP 19 Hz 的总耗时比旧实现少约 73.7%，但仍为无插件的 1.91–2.03 倍；尚未达到低扰动目标。
两个候选实现短测约 12–14 s，存在噪声，不能依据这些单次数据断言某个门限最优。
原始目录为 `logs/observability-20261118/qperf-cost-single-counter/`；每个模式的 manifest 保存插件及输入 SHA-256。
旧插件保存在同目录父级的 `libqperf-before.so.bin`，便于复核。

## 3. 后续 CPU 观测

默认诊断路线采用客户机现有定时器的有界栈快照，配合调度记录做归因；设计与限制见
[OBSERVABILITY.md](OBSERVABILITY.md)。该路线的成本必须独立测量，不沿用 syscall-only 的开销结论。
