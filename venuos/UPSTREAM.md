# 上游接缝台账

本文件记录 Venuos 相对上游基线的**所有**改动，供 rebase、评审与回馈上游使用。
机器可读的允许列表是同目录下的 `upstream-touched.txt`，由 `venuos/scripts/check-seams.sh` 校验。

- 上游仓库：`https://github.com/rcore-os/tgoskits`
- 基线 commit：见 `venuos/upstream-base.txt`（`ef5b1fa3d9be768abf530bde76124a98d935d910`，`dev` 分支 tip）
- 记录规则：`venuos/` 之外每出现一个新路径或新改动，都要在同一提交里登记表格与允许列表。

## 1. 已登记改动

| 路径 | 类别 | 原因 | 引入提交 |
| --- | --- | --- | --- |
| `os/StarryOS/kernel/src/mm/loader.rs` | fix | `map_elf` 把 VMA 的 `maximum` 权限位设成初始权限，导致只读代码段无法被 `mprotect` 扩写；官方 BuildStorm 镜像里的 `rustup` 带文本重定位，glibc 依赖该操作，缺了它所有工具链命令都失败。改为用 `backend.maximum_mapping_flags(flags)` 作为信封（与 `sys_mmap` 一致）。 | `95f38bd` |
| `test-suit/starryos/qemu/system/test-mprotect-maywrite/` | test | 上述修复的回归用例：文本段可临时加写并恢复执行、只读 fd 的私有映射可加写且写入不落盘。未修复内核 13 pass/1 fail，修复后 14 pass/0 fail。 | `95f38bd` |
| `AGENTS.md` | docs | 增加"Venuos 竞赛分支"一节，指向 `venuos/DEVELOPMENT.md` 与接缝检查脚本。 | `docs(venuos): add development rules and upstream seam ledger` |
| `README.md` | docs | 仓库树与正文各加一行，指向 `venuos/`。 | 同上 |
| `README_CN.md` | docs | 同上（中文版）。 | 同上 |

说明：表格里的"类别"取值 `fix`（改既有函数体）、`seam`（注册接缝）、`test`（新增用例目录）、
`docs`（上游文档的一行指针）。

## 2. 允许列表的使用

`upstream-touched.txt` 每行一个路径：

- 普通路径表示该文件允许与基线不同；
- 以 `/` 结尾表示**整个目录**都允许新增/改动（例如新增测试用例目录、新驱动 crate）；
- `#` 开头是注释；
- `venuos/` 目录本身不参与检查（脚本已排除）。

新增接缝时同步更新两个文件，并在提交信息里说明为什么必须改上游文件而不是放在 `venuos/`。
删除改动时也要同步移除，脚本会提示"已登记但当前没有差异"的陈旧条目。

## 3. 演进规则

1. **接缝只增不减式收敛**：能通过 `venuos/configs/*.toml` 表达的组合不要写成源码改动。
2. **每个 `fix` 提交独立可 cherry-pick**：不夹带重构；回归测试尽量同提交。
3. **新增驱动优先做成独立 crate**：靠 `model_register!` 自注册，接缝只落在
   `Cargo.toml` 与 `has_pci_endpoint_drivers()` 之类的特征列表上。
4. **上游合并回来时的顺序**：先 rebase 接缝提交（机械冲突），再 rebase `fix` 提交（人工确认），
   最后跑两架构构建 + BuildStorm 冒烟。
5. 如果某处改动被上游以等价形式接纳，把该条从台账和允许列表里删掉，并在提交信息里注明上游 PR。
