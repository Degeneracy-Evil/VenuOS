# 评测分数提取与记录

本目录保存评测分数的提取脚本、本次评测的详细报告和自动生成的分数索引。
原始 `评测结果.txt`（约 2.6 MB，包含编译和 QEMU 日志）和平台下载的源码 zip
不提交到本分支，避免比赛仓库膨胀；需要复查时使用平台下载的原文件重新生成。

## 当前记录

- 提交：`e4a5a96b`（`fix(ax-block): keep virtio root mount alive under slow host flush`）
- 平台评测时间：`2026-12-20 11:40:38` 至 `2026-12-20 13:47:16`（+08:00）
- 平台状态：`Accpted`
- 平台总分：`1716.5955146357119`
- 评测耗时：约 2 小时 6 分 37 秒
- 详细报告：[runs/2026-12-20-114038-e4a5a96b.md](runs/2026-12-20-114038-e4a5a96b.md)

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
