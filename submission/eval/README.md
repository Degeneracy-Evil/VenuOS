# 评测分数提取与记录

本目录保存评测分数的提取脚本、本次评测的详细报告和自动生成的分数索引。
原始 `评测结果.txt`（约 2.6 MB，包含编译和 QEMU 日志）和平台下载的源码 zip
不提交到本分支，避免比赛仓库膨胀；需要复查时使用平台下载的原文件重新生成。

## 当前官方基线

- 提交 `e3798ea7`，P0 对已捕获的 SIGSEGV 和 SIGBUS 警告按线程采样。
- 平台评测时间为 2026-12-24 21:30:14 至 23:53:26（UTC+8），状态为 `Accpted`。
- 平台总分 **1707.086870695306**，较同日 `c024ef58` 增加 204.7659。
- [P0 分数](runs/2026-12-24-213014-e3798ea7.md) · [修改前分数](runs/2026-12-24-171748-c024ef58.md) · [输出与判分复核](p0-20261224.md) · [历史记录](history.md)

本轮两端均无 1 MiB 截断提示，38 个非 LTP 可见分数均可从串口复算。两个架构的日志都在 LTP 期间结束，RV 未进入 musl。后续比较应同时跟踪平台时间预算、用例进度、单例结束标记与判分结果。

## 前期记录（2026-12-23）

- 提交版本：`9166d95c`（`fix(ax-task): take deadline yield current before
  timer refresh`）。平台状态 `Accpted`，总分 `1853.6000724719431`，较上一轮
  `fbbf4bf6` 的 `1891.6890997823898` 下降 `38.0890273104467`。
- 分项变化：LTP 四项为 `887 / 688 / 809 / 1143`（glibc-la / glibc-rv /
  musl-la / musl-rv），比上一轮的 `914 / 1108 / 797 / 1150` 合计减少
  `442`；其余测试点合计约 `-5.02`。平台正式评测对每套 libc 的 LTP 施加
  1200 秒外部超时，分数对测试完成速度敏感；当前数据不足以把 LTP 下降归因于
  本次调度修复，后续需要单独对照。
- 本阶段修复了 iCount 下 `SCHED_DEADLINE` 在 switch-out 窗口 replenish 时触发
  `0x444c_1108` 不变式 panic：`fa33a463` 允许该窗口 replenish，`9166d95c`
  在 yield refresh 前先移除 current dispatch，与 throttle 路径保持一致。
- 本地放宽 LTP 预算后的完整 RV 验证中，glibc LTP 2840/2840、musl LTP
  2820/2820 均执行完成并以 `rc=0` 结束；两套 libc 下的 `sched_getattr01`
  均为 TPASS；串口未出现 `ARCEOS_PANIC`、panic、Oops、BUG 或 ax-task
  invariant 失败。该验证为跑完 musl 将 harness 超时延长至 QEMU 自然退出
  （实际运行约 12 小时 52 分钟），因此不能直接与平台 1200 秒预算下的 LTP
  分数对比。
- 结论：deadline 相关 panic 已由平台评测和完整本地 RV LTP 验证，未再复现；
  本轮平台总分未提升，LTP 下降的原因尚未定位；形式化验证本阶段仍未
  展开。

下一阶段优先定位平台 LTP 在 1200 秒预算下的完成率波动（尤其 glibc-rv），
再评估是否需要性能优化；deadline 状态机的小状态模型/形式化验证继续准备。

## 用法

脚本只依赖 Python 3 标准库：

```sh
# 打印 Markdown
python3 submission/eval/collect_scores.py '/path/to/评测结果.txt'

# 指定提交版本并打印 Markdown
python3 submission/eval/collect_scores.py '/path/to/评测结果.txt' --revision e4a5a96b

# 另存为 CSV 或 JSON
python3 submission/eval/collect_scores.py '/path/to/评测结果.txt' --format csv --output /tmp/scores.csv
python3 submission/eval/collect_scores.py '/path/to/评测结果.txt' --format json --output /tmp/scores.json
```

记录一次新的评测：

```sh
python3 submission/eval/collect_scores.py '/path/to/评测结果.txt' \
    --revision <git-commit> --record submission/eval
```

`--record` 会：

1. 在 `runs/` 下写入本次的 Markdown 报告；
2. 按 `(提交时间, 评测开始时间)` 更新 `history.csv`，不会重复追加同一轮；
3. 重新生成按评测开始时间倒序排列的 `history.md`。

## 文件

- `collect_scores.py`：解析平台 HTML 结果页，提取状态、时间、总分和测试点表。
- `history.md`：带详细报告链接的分数索引。
- `history.csv`：可供脚本处理的机器可读索引。
- `runs/`：每次评测的详细 Markdown 报告。

平台页首总分和各 libc/架构列的合计均按页面原值保存，脚本不重新计算评分规则。
