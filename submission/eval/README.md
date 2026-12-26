# 评测分数提取与记录

本目录保存评测分数的提取脚本、本次评测的详细报告和自动生成的分数索引。
原始 `评测结果.txt`（数 MB，包含编译和 QEMU 日志）和平台下载的源码 zip
不提交到本分支，避免比赛仓库膨胀；需要复查时使用平台下载的原文件重新生成。

## 最新官方评测

- 提交 `f34e0238`，2026-12-26 19:10:58 至 21:37:47（UTC+8），平台总分 **2433.630225398408**，较上轮下降 12.0285。LTP 原始分从 19599 降至 19256，LA 增加 4216，RV 减少 4559。
- 全部 4841 条官方 LTP 记录均有可见退出行，两份串口都没有 1 MiB 截断。RV musl 在 force_erase.sh 中结束，未覆盖 fs_bind。RV glibc 第 897–992 项从 6.38 增至 57.55 客体秒，本地复测显示这一段对虚拟磁盘响应延迟敏感。
- [本次分数](runs/2026-12-26-191058-f34e0238.md) · [进度、输出与延迟对照](progress-f34e0238.md) · [历史记录](history.md)

## 上轮官方评测

- 提交 `38eeb017`，2026-12-26 13:58:31 至 16:25:00（UTC+8），平台总分 **2445.658697541959**，比上轮减少 83.2592 分。按上轮十条重复计分记录做单次估算后，LTP 原始分从 19928 变为 19599。
- RV glibc 的 memcontrol01–04 均正常退出，共通过 39 项。LA glibc 在 ftest 和 gen 系列出现长耗时，未跑到 memcontrol。RV 串口在 musl 截断，LA 可见两套 libc 的结束标记。
- [本次分数](runs/2026-12-26-135831-38eeb017.md) · [执行进度与复测](progress-38eeb017.md) · [memcontrol 本地回归](memcontrol-20261226.md) · [历史记录](history.md)
- [送测后串口修复与 I/O 超时复现](ltp-output-20261226.md) 回放核对 4365 条退出记录，在两架构上对照磁盘响应延迟、空闲时钟快进与冷读的影响。

[冷读、删除路径与不可见输出复核](ltp-cold-io-20261226.md) 补测上轮看不到的 458 项及未运行的 6497 项，核对原始退出码和汇总，记录双架构磁盘延迟对照。用 `python3 submission/eval/audit_ltp.py 评测结果.txt` 检查导出文件。

## 2026-12-26 上午官方评测

- 提交 `6b7a2af1`，2026-12-26 09:32:46 至 11:46:48（UTC+8），平台总分 **2528.917935558801**，比上轮增加 486.7188 分。
- LTP 官方记录从 1561 条增至 4953 条，两架构都进入 musl。两份串口均在 glibc 的 memcontrol04 截断，清理出错后重复输出的 Summary 被累计计分。比较功能与进度时请同时参考逐例复核。
- [本次分数](runs/2026-12-26-093246-6b7a2af1.md) · [重复计分与执行进度](progress-20261226.md) · [历史记录](history.md)

## 2026-12-25 晚间官方评测

- 提交 `5d6cd478`，2026-12-25 18:36:51 至 20:51:28（UTC+8），平台总分 **2042.199142627839**，比上轮增加 223.4062 分。
- 两架构的 glibc fs_bind03.sh 均得 37 分。RV 日志在 fs_bind13.sh 中结束，未进入 musl。LA 导出在 fs_racer_dir_test.sh 处截断，平台另有 306 条记录，合计 952 个 LTP 原始分。
- [本次分数](runs/2026-12-25-183651-5d6cd478.md) · [执行进度与输出核对](progress-20261225.md) · [历史记录](history.md)

## 本地耗时复核

[LTP 后续热点与退出可靠性](ltp-next-20261226.md) 对照 `6b7a2af1`。两架构、两种 libc 的 getrusage03 均通过 9 项，另做的 32 次连续复测全过。RV glibc 的 fork_procs 中位数从 2.90 降至 2.49 客体秒。报告单列千进程 futex 超时、fs_bind 与长测结果。

[LTP 性能优化与回归验证](ltp-optimization-20261226.md) 对照 480b54d6，3,720 次本地执行的客体耗时下降 19.4%，QEMU CPU 时间下降 22.1%。附 wait4、loop 解绑探针及常驻辅助程序单列结果。

[LTP 逐例计时与热点验证](ltp-bottlenecks-20261226.md) 覆盖 3720 次执行，分开统计客体时间、QEMU CPU 时间和指令，附用户缓冲区、进程创建、关闭文件和运行器的对照实验。

[fs_bind 与 cgroup v1 回归](ltp-fs-cgroup-20261225.md) 对照上一轮 P0，双架构两套 libc 的 fs_bind 均通过 96 项，检查数由 2489 增至 2583。另附 cgroup 原始调用与带参数单测的结果和计时。

[共享挂载和 cgroup 清理复测](ltp-p0-20261225.md) 覆盖双架构、两套 libc，6 项原超时挂载用例全部通过。每套 fs_bind 的通过检查数由 2231 增至 2489。

[RV 启动时间、LTP 耗时与串口输出](time-20261225.md) 记录了 `841bca5f` 的验证结果。新格式的评测页面或串口可用 `python3 submission/eval/timing.py <文件>` 查看组时长和慢例。

## 挂载传播回归

- 提交 `2e3e746b`，2026-12-25 15:37:35 至 17:55:56（UTC+8），平台总分 **1818.792974810394**，比上轮下降 137.2292 分。
- 非 LTP 增加 0.2629 分。两架构 glibc 在 fs_bind03.sh 同一步停止，LA musl 整组缺失。串口未截断，未见上轮 OOM。
- [本次分数](runs/2026-12-25-153735-2e3e746b.md) · [掉分与挂载传播复核](mount-20261225.md) · [历史记录](history.md)

## 内存压力对照

- 提交 `9cd739ab`，2026-12-25 12:17:04 至 14:30:00（UTC+8），平台总分 **1956.0221584296416**。相比 e33880b6 下降 6.5311 分。
- 非 LTP 增加 36.4758 分。RV glibc 在 dma_thread_diotest 期间内存耗尽并 panic，后续 278 条记录缺失。LA 在 glibc 阶段截断串口，musl 仍有官方分数。
- [本次分数](runs/2026-12-25-121704-9cd739ab.md) · [掉分与内存压力对照](oom-20261225.md) · [历史记录](history.md)

## 功能基线

- 提交 `e33880b6`，2026-12-25 06:38:40 至 08:41:56（UTC+8），平台状态为 `Accpted`。
- 平台总分 **1962.553252766167**，比 P0 增加 255.4664。LTP 原始分从 1799 升至 4540。
- [本次分数](runs/2026-12-25-063840-e33880b6.md) · [功能与输出复核](functional-20261225.md) · [P0 复核](p0-20261224.md) · [历史记录](history.md)

38 个非 LTP 分数和 1,453 条可见的 LTP 退出记录均与平台明细吻合。RV 未进入 musl，LA musl 串口导出在 1 MiB 处截断，平台仍有后续计分记录。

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
