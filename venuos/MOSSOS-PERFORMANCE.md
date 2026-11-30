# MossOS 性能对照与快速迭代

最终选定源码、正式配对结果和冻结产物见 [BuildStorm 验收报告](BUILDSTORM-RESULT-20261124.md)；本文件保留各轮候选及当时的判断。

## 1. 比较条件

本分支从 `a840ba7` 建立，目标是在一天内连续优化官方 BuildStorm 编译负载。
按本次用户授权，开发轮只在关键点执行定向功能回归与单轮性能筛查，不逐项运行双架构三轮矩阵。
只有同机、同镜像、同 QEMU、同 vCPU 与内存配置的完整成功结果才能用于比较。

### 1.1 输入与计时

Venuos 按迭代使用 batch、wide 和 thp-always 配置，并在各轮清单记录配置摘要；MossOS 来自本地参考仓库的独立工作树，
保留原检出的用户改动。客户机负载保持 `/glibc/buildstorm_testcode.sh`，不修改工具链、
编译对象、作业数和判定标准。RV64 为 8 vCPU、LA64 为 12 vCPU，两者内存均为 8 GiB，
使用官方 QEMU 10.0.2 与磁盘快照，计分轮不开性能探针。

### 1.2 证据与结论

每轮冻结内核与输入摘要，保存串口、物理核绑定、宿主资源采样和官方成功标记。
原始资料位于 `logs/mossos-20261123/`。单轮筛查用于淘汰候选；尚未取得同条件 MossOS
结果时，不将其历史报告的 354 秒当作本机门槛，也不宣称已经达到目标。

## 2. ELF 装载候选

现有 `map_elf()` 把 RV64 的所有 ET_DYN 都送入内核重定位，并在全局 `ELF_LOADER`
互斥锁内预填充全部 PT_LOAD。普通动态主程序和动态解释器因此承担额外文件读取、缺页和锁内工作。

### 2.1 重定位责任

第一轮让带 PT_INTERP 的主程序及其解释器保持按需映射，由解释器处理用户态重定位；
无解释器静态 PIE 继续沿用现有内核路径。Linux 对照固定为
[v6.12 的 load_elf_binary 与 load_elf_interp](https://github.com/torvalds/linux/blob/v6.12/fs/binfmt_elf.c)。
不更改 VMA 权限、COW、EOF、执行文件写入排斥、解释器解析或 exec 发布事务。

回归 `venuos-elf-interpreter` 构造自有微型解释器，不消费 PT_DYNAMIC，
从初始栈的 AT_ENTRY 定位主程序，用 mincore 检查未访问的第二个 BSS 页仍未驻留。
分别经 `execve` 和 `execveat` 观察子进程退出状态，避免只验证构建。
主程序和解释器还携带不应由内核消费的重定位输入，但该输入不能单独承担缺陷敏感度证明。

初版仅检查异常重定位是否被消费，Linux 与旧内核都通过，已拒收该结果作为回归证据。
追查发现 `apply_relocations()` 对预先填零的 Vec 使用可追加的 `CachedFile::read_at()`，
未覆盖原零前缀，因而会把首个动态条目当成 DT_NULL。该历史问题单独记录，
本轮不顺带改变静态 PIE 重定位语义；性能修正针对实际执行的全段预填充。

### 2.2 缓存锁范围

第三轮候选用 `Arc<ElfCacheEntry>` 为不可变 ELF 头部提供跨缓存淘汰的稳定所有权，
缓存锁只保护 LRU 查找和填充，私有地址空间的 reset、映射和辅助向量构造在锁外进行。
不引入另一份缓存或全局登记表；缓存 miss 暂时仍在原锁内读取文件，避免另造并发填充协议。

替代方案是保留全程串行化、取消 ELF 缓存或新增每文件状态机。前者保留已知串行边界，
后两者分别增加重复读取或生命周期复杂度，先采用稳定引用缩小原锁范围。
并发调用只共享不可变条目；每次装载仍独占其未安装地址空间和执行文件访问守卫。
失败由现有 builder 回收，不发布半成品映像。回滚恢复原内核即可，无磁盘格式迁移。

## 3. 验证记录

验证随关键迭代补充，只有实际结束的命令和后置条件写为通过。

### 3.1 功能检查

第一轮先运行旧内核的解释器职责回归，再实现修复并执行同一输入。
完整官方编译用于性能和真实工具链装配检查，不替代直接系统调用回归。

最终驻留回归的旧内核四条路径都以子进程状态 256 失败，外层 xtask 返回失败；
同一 C/汇编输入在 Linux 6.12.116 和第一轮候选上四条路径均为 0，外层成功。
原始记录分别为 `elf-red-residency.log`、`linux-elf-final-proof/`、`elf-green.log`。
最初的配置解析失败与未识别缺陷的旧判定均保留，未计作通过证据。

### 3.2 性能筛查

基线与候选使用冻结资产运行，后续保留有效收益、回退无收益或引入失败的方案。
最终报告分别列出 Venuos 相对起点与相对 MossOS 的耗时，保留未验证范围。

首轮开发筛查中，Venuos RV64 起点为 970.37 s，MossOS RV64 为 741.62 s、LA64 为 673.67 s，
均通过官方三项判定，产物大小分别为 RV64 1681000 B、LA64 1714568 B。
这些轮次在同一 NUMA 节点的不同物理核组并行执行，并共享只读根盘输入，
用于确定候选门槛，不能替代后续串行同核复测。需要至少减少 RV64 耗时约 23.6%。

开发筛查持续记录如下，均通过官方工具链、小构建和完整编译三项判定。

| 轮次 | RV64 完整编译/s | LA64 完整编译/s |
| --- | --- | --- |
| 起点 a840ba7 | 970.37 | 未独立测量 |
| MossOS | 741.62 | 673.67 |
| 第一轮 ELF | 940.26 | 754.03 |
| 第二轮所有者排序 | 934.85 | 未计时 |
| 第三轮 ELF 锁范围 | 935.47 | 仅构建 |
| 第四轮 CPU 基址 | 928.64 | 未计时 |
| 第五轮 32 页窗口 | 915.85 | 747.88 |
| 第六轮缓存同步合并 | 918.66 | 755.60 |
| 第七轮单页条带临界区 | 903.56 | 未单独测量 |
| 第八轮自动 THP | 896.48 | 589.05 |

截至第五轮，RV64 相对起点缩短约 5.6%，仍未达到目标。
第五轮宿主窗口测试的高位截断变异稳定失败，恢复后 xtask 所选 17 个包全部通过。
第六轮定向 Clippy 覆盖 starry-kernel、cpu-local、ax-fs-ng 的 112 项组合，全部通过；
这里的检查完成于第七轮 Rust 改动之前，不能替代后续改动的检查。
原始日志位于本地 `venuos/logs/mossos-20261123/`，未纳入 Git。

## 4. 批量映射所有者

已有 RV64 内核采样中，`publish_prepared_pte_owners()` 的逐项 `seen.contains()`
占正式窗口 1,690 / 33,331 个内核样本，其中 1,655 个来自 `try_clone()`。
这说明需要检查 fork 批量验证的算法成本；采样占比不等于整个编译墙钟占比。

### 4.1 去重复杂度

该方法先准备全部发布对象，确认成功后才发布第一个页所有者；目前另用 Vec 逐项扫描已见键，
n 个驻留页需要约 n²/2 次比较。候选保留可失败的预分配与原始发布顺序，单独排序已准备的键，
通过相邻项判重，将检查降为 O(n log n)，不改动 PTE、rmap、RSS 或回滚状态机。

### 4.2 功能边界

同批键都属于当前地址空间，完整键由 `MappingSlotKey` 的既有 Ord 定义。
重复项仍在任何发布之前返回 BadState；申请临时键容量失败仍返回 NoMemory。
复用已有真实 fork/COW、映射撤销与 MM 生命周期回归，不按算法步骤另造重复测试。

## 5. CPU 基址热路径

RV64 的 `read_cpu_base()` 通过当前执行上下文的 `cpu_area_base()` 读出地址。
既有正式窗口内联采样在这条调用链观察到大量 `from_initialized_base()`，包括锁守卫、
IRQ 上下文和 per-CPU 分配器的重复身份校验；LA64 通过独立锚点读取，没有同一热点。

### 5.1 发布不变量

第四轮让原始地址读取直接消费 `raw_cpu_binding()` 的稳定代际结果。
普通上下文只能由 `bind_cpu(CpuAreaRef)` 发布地址，CPU 区域的身份字段在关闭前不可变；
启动上下文只有在离线前缀完成验证、安装以后才成为架构 current。
原始整数读取不创建引用，代际协议仍负责拒绝未绑定及正在解绑的上下文。
需要区域能力的调用方继续使用 `cpu_area()`，保留完整 typed 重建。

### 5.2 验证边界

不改变绑定和解绑的原子访问顺序，不新增缓存或 unsafe 构造器。
真实 SMP 内核回归与完整官方多进程编译负责覆盖实际锁、IRQ、分配器及迁移路径，
另用冻结的第三轮和第四轮测量它的独立影响；LA64 最终轮检查共享实现的组合结果。

## 6. 邻页批次窗口

第一轮官方筛查为 RV64 940.26 s、LA64 754.03 s，均通过完整编译，但仍高于同机 MossOS。
第五轮在现有只读缓存邻页机制上试验 32 页窗口，以摊薄硬件缺页、VMA 规划与发布批次的固定成本。
不改变官方任务、内存容量或磁盘同步语义。

### 6.1 容量与接口

新增默认关闭的 `venuos-fault-around-wide`，依赖现有 batch；未启用时保持 8 页。
缓存页窗口的 wanted 位图从 u8 扩展为 u32，slot 和相对偏移仍有界于 32 页。
这是本竞赛分支新增、尚未发布的共享接口，现有内核及测试调用在同一改动中迁移，
不保留双份实现；其他调用方需要用 `u32::from(mask)` 转换旧的显式 u8 掩码。

### 6.2 发布与失败

窗口按 128 KiB 对齐，包含在同一个 2 MiB 页表范围内。只有已驻留、完整、只读文件页参与，
不为可选邻页额外发起 I/O；每页仍核对 VMA 身份、权限、交换状态、缓存代际与 EOF。
所有准备资源仍由既有 pin、slot、mutation 和回滚对象拥有，批次分配失败时回到需求页路径。
扩大数量不跳过逐页有效性检查，也不扩大独占锁内的申请与 I/O 工作。

替代方案是保持 8 页、采用 16 页或重做 folio 分配器。本轮先试验 32 页的既有机制，
使用相同生命周期回归、包含高位与 EOF 的缓存窗口证明及完整编译筛查；没有收益时可关闭 feature。
设计和实现作为实验分支保留，合入前仍需内存领域审查。
## 7. 批次缓存同步

第六轮只合并已有只读批次的指令侧同步。`PageObject::prepare_executable_mapping()`
仍是单页调用的完整入口；新增私有数据侧准备步骤，供批次逐页完成范围验证与清理，
再在首个 PTE 发布之前调用一次既有 `ax_cpu::cache::flush_icache_all()`。

### 7.1 共同性与保留差异

| 位置 | 数据侧准备 | 指令侧同步 | 所有权与选择 |
| --- | --- | --- | --- |
| `components/axcpu/src/arch/riscv64/cache.rs` | coherent CPU stores，无额外指令 | `asm::flush_icache_all` 的 fence.i | 当前目标静态导出，保留用户返回同步 |
| `components/axcpu/src/arch/loongarch64/cache.rs` | coherent CPU stores，无额外指令 | `asm::flush_icache_all` 的 ibar 0 | 当前目标静态导出 |
| `components/axcpu/src/arch/aarch64/cache.rs` | 每范围 dc cvau 与 dsb ish | 原有全局指令侧失效和屏障 | 远端异常返回仍完成上下文同步 |
| `components/axcpu/src/arch/x86_64/cache.rs` | coherent CPU stores，无额外指令 | CPUID 与编译器屏障 | 其他执行 CPU 仍由既有协议协调 |
| `mm/aspace/objects.rs` | 验证 EXECUTE、缓存属性及 retained frame 范围 | 单页入口仍自行同步 | 持有帧或有效 provider pin |
| `lifecycle/fault_around/batch/apply.rs` | 对每个有效 leaf 调用数据准备 | 全批次一次，先于任何新 PTE | cache backing 守卫和 structure IRQ-save 锁覆盖全部步骤 |

共同机制放在 MM 批次事务层；目标指令、缓存几何和静态后端选择仍在 axcpu。
不新增 trait、架构枚举、运行时分派或另一套同步登记状态。

### 7.2 顺序和回滚

所有页面已经完成可失败的准备，帧由批次及 provider pin 保持；缓存 backing 守卫排除替换，
结构锁关闭中断，避免数据清理、指令同步和 PTE 安装之间发生迁移。
先逐页清理，不能用短路 any 跳过后续页面；随后一次指令同步，最后按原顺序安装 PTE。
条带锁和既有 mutation、发布、回滚协议不变。安装失败前发生的缓存维护没有所有权副作用。

替代方案是保留逐页同步或新增全局惰性 fence 协议。前者作为冻结的第五轮基线，
后者涉及跨核迁移和所有内核写入路径，不纳入本轮。其他单页、populate、protect 调用不改语义。
回滚可直接恢复第五轮内核，无持久格式和用户 ABI 迁移。

### 7.3 验证矩阵

复用 `syscall-test-exec-cache`，扩展为共享和私有两种映射、32 页逐页执行校验。
相同输入先在 Linux 6.12.116 双架构及第五轮 LA64 通过，再检验本轮 RV64/LA64。
该系统回归证明内核写入后的重新取指，不把 QEMU 的结果当作真实缓存硬件的完整证明。
目标构建和真实 MM ktest 覆盖竞赛双架构；x86_64、AArch64 通过项目静态检查验证共同机制组合，
其硬件运行保留为未验证范围。最后用未插桩官方编译决定性能收益。

## 8. 单页条带临界区

已有双架构采样中 `PageTableDomain::lock_range()` 的固定 64 容量数组复制出现在需求页和邻页发布路径。
第七轮增加私有 `with_locked_range()`：单页范围直接持有对应 IRQ-save 条带守卫，
跨页或空范围继续走既有按序、去重的多条带路径。闭包限定原有 PTE 操作，不能分配、阻塞或访问用户内存。
不增加另一份锁，不改变条带映射、结构锁顺序、IRQ 恢复和页所有者。

替代方案是减少条带总数或堆分配多锁守卫。前者改变竞争行为，后者把分配引入缓存排除区；
当前扩展只避免常见单页路径构造完整数组。普通缺页和只读批次共同使用，其他调用方保持原路径。
增强既有 IRQ 恢复 ktest，覆盖单页、多页、空范围和入口已关中断的嵌套情况；
宿主范围测试与真实双架构 MM 回归复用。以冻结第六轮内核比较独立收益。

## 9. 可选匿名透明大页策略

前五轮仍有明显差距，采样中的匿名页清零和完整缺页事务占用显著。第八轮复用已有 THP
分配、split deposit、COW 与回退协议，增加默认关闭的 `venuos-thp-always`，
对匿名、非显式大页映射的 Default 建议允许尝试 PMD 叶，摊薄逐页事务成本。

### 9.1 语义与替代方案

Linux 的全局 always 策略允许未显式建议的匿名 VMA 使用 THP，仍受 NOHUGEPAGE 和进程禁用限制，
见固定 [Linux v6.16 huge_mm.h](https://github.com/torvalds/linux/blob/v6.16/include/linux/huge_mm.h#L258-L300)。
本地 Linux 6.12.116 的 LA64 配置启用 THP_ALWAYS，RV64 配置未启用 THP；
后者只能核对普通 mmap、fork、protect、discard 的可观察数据语义，不能证明 PMD 分配。
现有 ExceptAdvised 状态仍要求 Prefer，本轮不扩大该参数的版本兼容声明。

仓库已有 CowBackend 匿名描述符的 TRANSPARENT_2M、实际 PTE 大小选择、
独占/共享拆分、申请失败回退和直接内核回归，不新增分配器或页所有者。
当前分支历史与开放 PR/issue 检索未发现等价自动策略；相关 #2578 仅收敛 VMA 访问，
不提供 THP 策略。保持 madvise、扩大只读邻页和增加匿名批次也是候选；
前两者不能减少大段匿名内存的需求页事务，后者需另造批量所有权，先复用成熟大页边界。

### 9.2 约束、所有权和回滚

`PageSizePolicy::fault_leaf_size()` 是唯一策略选择点。Disabled、Avoid 强制 base，
ExceptAdvised 仅允许 Prefer；显式 Huge 和普通 Base 的既有语义保持。
`fault_transaction_page_size()` 继续要求完整 PMD 在当前 VMA 内、无交换条目或已占用兄弟叶，
分配失败按既有协议缩到需求 base page，已有页面不做后台合并或重分配。
物理帧、split deposit、rmap、RSS 由已有事务拥有，失败和退出不引入新释放责任。

代价是稀疏映射可能多占内存，并增加部分撤销时的拆分工作。用官方固定 8 GiB 配置
检查完整编译、峰值宿主 RSS 和是否出现回收/失败；收益不足或不稳定就关闭 feature。
配置与代码均可独立回退，无磁盘格式或用户态工具修改，合入前需要 MM 领域设计与代码审查。

### 9.3 验证边界

增强现有 VMA 策略测试覆盖建议与进程状态组合，增强现有 THP fault ktest 同时验证
Prefer、Default、Avoid 的实际 PTE、页所有者和拆分资源，复用既有分配回退及部分 mprotect、
munmap、mremap、fork/COW 回归。先在 RV64 真实执行，再在 LA64 关键点复核。
系统层扩展现有 mm-transition-safety 的匿名 COW/discard 场景到一个完整对齐 PMD，
核对父子隔离、部分保护及撤销后的保留页面；Linux 双架构使用同一 C 输入。
性能用独立冻结资产和未插桩官方编译，不能用测试耗时代替 BuildStorm。

Linux LA64 参考内核使用 16 KiB base page，旧 MM 用例硬编码 4 KiB 导致固定映射参数被 EINVAL 拒绝，
记录于 `linux-mm-transition-la64.log`。用例现改用 sysconf(_SC_PAGESIZE)，继续执行相同断言，
没有跳过失败路径。2 MiB 场景在 Starry 的 4 KiB 配置覆盖完整 PMD；Linux LA64 上只证明数据语义，
不将其当作同大小 PMD 的证据。

## 10. 关键点结果与串行复测入口

第八轮固定资产已通过 RV64 250 项、LA64 254 项真实 ktest，含 THP 建议策略、
实际 PMD、分配失败回退、拆分、fork/COW，以及条带锁 IRQ 恢复。
扩大后的 MM 系统用例在候选与 Linux 6.12.116 双架构都通过，
候选进程禁用和启用 THP 时均完成保护、丢弃、重取及部分撤销，父进程数据保持。
Starry 本次增量宿主测试全部通过，Clippy 的 96 项 Starry 组合通过；
此前 cpu-local 与 ax-fs-ng 已在第六轮定向 112 项组合中通过。

第六轮单次筛查相对第五轮没有明确收益，不把同步调用减少直接换算成性能收益。
第八轮 LA64 暂时快于本机 MossOS 单轮约 12.6%，RV64 仍慢约 20.9%。profile 使用另一次 QEMU 11.1.1 插桩会话，
其耗时不计入官方 QEMU 10.0.2 的成绩。

### 10.1 复测协议

新增 [run-frozen-buildstorm.py](scripts/run-frozen-buildstorm.py)，复用
[buildstorm-baseline.py 的 run_round](scripts/buildstorm-baseline.py) 的官方判定、计时和物理核绑定。
`run_round` 的可选直接启动参数只改变参考内核的启动方式，其他消费者保持既有路径。
输入清单必须声明 `kernel_kind=starry|moss`、完整资产哈希和官方 CPU/内存配置；
MossOS 的 `starryos.bin` 保存其可直接启动的 kernel-rv/kernel-la，沿用对应 VirtIO 接线。

每轮从相同输入复制独立根盘，校验内核、QEMU 和磁盘摘要；通过 fdatasync、fadvise、
PROT_NONE 映射和 mincore 证明冷盘。FD 与观测映射保留到运行结束，
避免本机重新打开或重建映射后出现头部页重新驻留。宿主验证从 7602176 驻留字节降到零，
后续五次检查仍为零，文件摘要保持；早期观察方式造成的重新驻留未被当成有效冷盘。

两个内核逐个执行，复核同架构两次的 vCPU/emulator 物理核列表相同，
且输入镜像、QEMU 哈希一致，期间不开构建或 profiling。输出目录必须是新目录，示例：

```bash
python3 venuos/scripts/run-frozen-buildstorm.py \
  venuos/logs/mossos-20261123/moss-rv64 \
  venuos/logs/mossos-20261123/serial-moss-rv64 --arch rv64 --node 1
python3 venuos/scripts/run-frozen-buildstorm.py \
  venuos/logs/mossos-20261123/round8-rv64 \
  venuos/logs/mossos-20261123/serial-candidate-rv64 --arch rv64 --node 1
```

此处是可复跑的命令形态，尚未结束的实际复测不记为通过。

## 11. 调度参数实验

第九轮尝试 20 ms 公平服务请求，第十轮进一步使用 100 ms 周期维护。
两轮均未改善第八轮结果，现已撤回配置接口、运行时环境解析和相应候选 TOML，
最终代码使用原有默认公平服务请求与 10 ms 周期。源代码与设计保留在 `d0eac80`、`5869f37`。

| 候选 | RV64 官方编译 | 行为验证 | 结论 |
| --- | --- | --- | --- |
| 第九轮 20 ms Fair | 898.25 s | 配置拒绝、真实 Fair 唤醒/Idle/hrticks 通过 | 无收益，撤回 |
| 第十轮 20 ms Fair + 100 ms tick | 899.31 s | kernel-timer 通过，既有 SCHED_BATCH 唤醒断言失败 | 淘汰，不修改断言 |

证据位于 `fair-contract-round9-rv64.log`、`timer-round10-rv64.log` 与 `fair-round10-rv64.log`。
当时标准库测试通过的是允许列表中的 17 个依赖方，未包含 ax-task；该事实不用于冒充新接口单测。

## 12. RISC-V 指令同步实验

第十一轮以默认关闭的 SBI RFENCE 全 hart 发布、任务 CPU/代际观察替换重复用户返回同步。
完整编译为 951.18 s，慢于第八轮 896.48 s，故整组机制撤回；最终用户返回仍保留原 `fence.i`。
不保留没有收益的新 unsafe 入口、固件依赖或用户绑定接口。
进一步核对 [QEMU 10.0.2 的 RISC-V 翻译器](https://github.com/qemu/qemu/blob/v10.0.2/target/riscv/insn_trans/trans_rvi.c.inc#L891-L904)，
该版本的 fence.i 仅结束当前 TB，不清空翻译缓存；不再以“避免全 TB 失效”为收益前提扩展该方向。

实验提交 `23674e7`、`555c7f3`、`d9bec4a`、`b22f98c` 留存设计和代码。
双模式 32 页执行缓存、远端执行与 LOCAL 后迁移在 Linux 6.12.116 和冻结候选均通过；
解释器四条 exec 路径及 251 项实际内核测试通过。部分可执行写入的错误路径另有确定性红绿证明。
4 包 185 项 Clippy 与 HAL/runtime 专用 RISC-V 配置 47 项通过。
这些证据证明实验执行情况，不能弥补其性能退化，也不能替代实体指令缓存证据。

## 13. 内存复制内联预算实验

第十三轮通过 BuildInfo.rustflags 追加 LLVM `--max-store-memcpy=32`，保持 ABI、目标指令集、
栈保护和帧指针配置。冻结内核 `.text` 从 7575622 增至 7994112 字节，增加约 5.5%；
完整官方编译为 898.42 s，相比第八轮 896.48 s 未测出收益。候选 TOML 已撤回，
复现配置与产物保留在提交 `32b5b43` 及冻结资产中。

## 14. 所有者序列化的 Slab 实验

`venuos-parallel-slab` 将远程释放的 CAS、计数和 hint 发布纳入原 owner slab 锁，
使不同 owner 的字节操作可以并行，继续排除本地 IRQ/迁移；默认路径保留全局门。
所有权、锁顺序、回退和验证边界保留在提交 `2c114f7` 的 `venuos/SLAB-PARALLEL.md`。

初步验证中，现有 SMP4 memtest 的并行分配和跨 CPU 同时回收在 RV64/LA64 通过，
ax-alloc 的 8 项 Clippy 通过，包含两架构专用组合。冻结第十四轮 RV64 的 250 项 MM 内核测试、
扩展 COW/保护/丢弃/撤销及四条解释器路径通过。完整编译为 902.74 s，未超过第八轮 896.48 s。

ArceOS test CLI 不提供自定义 build-config 或 feature 参数，实验通过已有
`cargo xtask arceos qemu -p arceos-test-suit` 入口，使用 venuos 构建配置显式选择原 memtest
及候选 allocator 特性，沿用 suite 的 QEMU 配置、失败匹配和完整成功 marker。
没有临时修改共享测试构建配置，也没有使用原生 Cargo 入口。

## 15. 默认 Fair 请求下的周期实验

保留原 Fair 服务请求，单独检查现有周期参数：100 ms 仍触发原 SCHED_BATCH 进展断言，
未进行该配置的新性能运行。20 ms 下原 Fair 唤醒、Idle 和 hrtick 用例通过，kernel-timer
也通过，证据为 `fair-default-tick20-rv64.log` 与 `timer-default-tick20-rv64.log`。
第十五轮组合并行 slab 与 20 ms 周期，未改变硬件计数器频率或官方编译计时。
周期平衡回退可能增加等待，吞吐与尾延迟须分别理解，不作为系统新默认。
该组合完整编译为 885.60 s；并行筛选约 1.2% 的差异仍需去掉 slab 变量后独立复核。

## 16. 有界 Inode 缓存容量

完整采样的 metadata 调用链可见 `InodeCache::publish_load` 的淘汰和 BTreeMap 移动。
现有 inode-table cache 只有 128 条；第十六轮通过默认关闭的 `large-inode-cache` 选择
4096 条，分别经 ax-fs-ng 与 Starry 特性转发。先用第八轮调度与 allocator 作独立对照。

### 16.1 Canonical 状态与写回

`InodeCache` 继续持有唯一 `SharedInodes`；reader、load version、generation、dirty 标记、
失效和 inode-table block 写回完全沿用原实现。`publish_load` 在全 dirty 时仍拒绝新增缓存，
`make_room` 仍先完成所需写回再移除 victim。mount 与 reset 的构造点都消费同一个容量常量。
不添加第二份 metadata cache，不删除同步、不降低 journal 或 fsync 保证。

### 16.2 验证与代价

不增加固定容量断言；复用既有小容量驱逐、脏页、失效、生命周期与一致性测试，
通过受影响包 Clippy、标准库入口和完整 BuildStorm 判断是否保留。
缓存元数据内存随条目数和 inode_size 增长，满缓存 miss 的 LRU 扫描上限也从 128 增至 4096，
因此更多条目不保证更快；没有完整负载收益时撤回配置与转发。取消特性即回到原容量。
第十六轮完整编译为 895.03 s，与第八轮接近，未形成有用的独立收益。
受影响 12 项 Clippy 通过。标准库入口首轮因宿主 mke2fs 默认 orphan_file
导致原有 filesystem_growth 两项预检失败，不能算通过；不修改系统配置与测试判定，
使用进程局部 MKE2FS_CONFIG 去掉该不支持的默认 feature 后，所选 18 个包全部通过，
证据为 std-round16-supported-mkfs.log 与 mke2fs-environment-proof.json。

## 17. 不可变 COW 来源共享

完整 timed 采样中的 memcpy 叶样本有 528 条来自 `MmPin::handle_page_fault_result`，
282 条来自 `MappingOperation::clone`，242 条来自 mutation publication，217 条来自 deposit preparation。
这些是内核样本的父调用分组，不是完整墙钟占比；它们支持先缩小经常移动的缺页计划值。

### 17.1 来源生命周期

`CowBackend` 的 file、原始虚拟坐标与文件偏移在现有实现中只读，split/shrink 改变 backend.start，
保留原文件坐标；`with_start` 重定位会创建新描述并按同样的有符号位移移动文件虚拟基址，
保持原快照不变。第十七轮以 Arc 保留该不可变 tuple 及匿名名字，避免每次 fault-plan/VMA clone
复制完整 CachedFile、重复增加其多个内部引用或分配名字 String。仅在创建来源时分配共享描述，
fault clone 不增加分配。`file_info` 仍返回原有 String；页索引、rmap、fork COW 层、MappingId、
写入排他 token、cache epoch 与发布/回滚边界不变，不新增公共接口或 unsafe。

CachedFile 本来已经共享缓存和 readahead。包装层保留至少一个底层强引用，直到最后一个
source clone 消失；cache prune 的“仅 registry 引用”条件不能在这些 clone 存活时成立。
名字不可变，proc maps 输出仍复制相同 UTF-8 字节。来源创建多一个 Arc 控制对象，
空名字也需要共享描述，是否值得保留由实际负载判断。

### 17.2 验证与取舍

复用真实文件/匿名缺页、fork、split/shrink、COW、写入排他及回滚 ktest、MM 系统用例与解释器回归，
不添加只回读私有字段或大小的测试。候选先使用第八轮 allocator、tick 与 inode 容量，
以独立完整 BuildStorm 比较收益；失败实验的可选参数不混入该对照。

## 18. 缺页策略快照共享

第十七轮已冻结并独立计时，MM 转换、四条 ELF 入口及两种可执行缓存重映射均通过。
其 Clippy 已通过 64 项组合，第 65 项运行时主动停止，以便下一候选编译；不记为完整通过。

### 18.1 策略的单一不可变所有者

第十八轮把 MappingOperation 私有 dispatch enum 放入一个 Arc，fault plan、VMA 和回滚
快照只复制该引用及既有 write-access token。split/shrink 通过 Arc::make_mut 在修改前
复制独占策略，保留所有旧快照。没有把 mutable VMA 坐标放进共享锁，也没有新增 page/cache
索引。fork 仍调用各 backend 的 clone_map 并建立独立的 MM write-access token；PTE、
MappingId、页 owner、cache epoch、写回及 TLB receipt 沿用原协议。

第十七轮仅共享 Cow 文件描述仍需要复制整个 enum，Linear/Cow 的其余字段继续撑大计划值。
本轮用策略边界的一次共享取代第十七轮内层 Arc，恢复原 Cow 文件 tuple/String，避免每个
来源额外分配两个共享对象。FileBackend 原本已共享其内层对象，继续沿用其 canonical domain。
保持现状会继续复制完整策略；Box 虽缩小移动却不能廉价 clone，因此采用 immutable Arc。

### 18.2 失败、验证与取舍

策略新建、fork、元数据分裂可能多一次 Arc 分配；fault plan clone 不分配。元数据修改前的
Arc::make_mut 与现有 infallible String/Arc 创建采用同样的内核 OOM 处理，未伪造成功或放宽错误。
拆分失败时原 published VMA、回滚快照和页所有权不受影响。保持现有大模块只修改其私有表示，
让四类 dispatch 和原生命周期测试处于同一边界，不在本轮同时拆分源码。

复用原 split/relocation、fork、file invalidation、write-exclusion、取消和 MM 发布回归；
现有内部测试只调整对私有 Arc 的借用，全部断言保持原样。先真实执行 ktest 与系统回归，
再按完整编译耗时决定保留。该实验不改变公共签名、syscall 参数或持久磁盘格式。

## 19. 撤回无独立收益的可选路径

第十八轮冻结后移除并行 slab 与扩大 inode cache 的实现、Cargo 转发、专用配置和 slab 设计副本，
既有 memtest 恢复分支起点，不把没有收益的 unsafe 发布路径留在交付树中。原实验和验证可从
`2c114f7`、`f13b464` 及本地冻结日志复核。默认 allocator、inode 容量与第十八轮实际启用路径一致。
第十五轮仅说明组合可能有收益，20 ms tick 仍需在默认 allocator 下独立筛选。

## 20. 官方 RISC-V 模型代码生成

第十九轮只在独立 QEMU 构建配置中启用 Zba、Zbb、Zbs 的代码生成，保持用户态工具链、
官方工作负载和 QEMU `-cpu rv64` 参数不变。该配置不能直接用于未确认支持这些扩展的实体板。

### 20.1 能力依据

官方 QEMU 10.0.2 的 QMP `query-cpu-model-expansion` 对 rv64 返回三项均为 true，完整输出
保存在 `official-rv64-cpu-model.jsonl`。源码依据为
[QEMU v10.0.2 RISC-V CPU](https://github.com/qemu/qemu/blob/v10.0.2/target/riscv/cpu.c)，
编译器扩展说明见 [LLVM 22.1 RISC-V Usage](https://releases.llvm.org/22.1.0/docs/RISCVUsage.html)。
本轮不启用向量或新的浮点状态，不改变现有 ABI、上下文保存、缓存维护或物理内存对齐契约。

### 20.2 参数来源与验证

`build-riscv64-qemu-bitmanip.toml` 通过根级 `BuildInfo.rustflags` 追加 target-feature，
保留自动栈保护、frame pointer、DWARF 与链接参数。构建后核对实际 rustc 参数及 ELF
RISC-V attributes，再执行原官方完整编译。默认构建配置不变；没有稳定收益时撤回配置。

第十八轮撤回未启用的 allocator/inode 源码后，已构建的 ELF 因布局不同被 fixed-elf
一致性门禁拒绝，未运行用例，不计为通过；保留 `mm-transition-round18-source-mismatch.log`。
当前清理后的内核单独冻结为 `round18-clean-rv64`，三个系统用例按其摘要重新验证，
不放宽 section 比较，也不把拒绝记录当成功。

## 21. 有界堆增长预填充

第二十轮针对小步 `brk` 扩张复用现有整段 populate 事务：最多 256 KiB 的新增区间尝试
一次准备并发布页面，减少之后逐页用户缺页、策略快照和 mutation receipt 的往返。
该策略通过默认关闭的 `venuos-heap-prefault` 选择，大增长继续按需映射以保留 THP 机会。

### 21.1 语义与所有权

`sys_brk` 的精确 break、范围和 RLIMIT_DATA 检查不变。`resize_heap_break` 仍只处理
原始请求覆盖的新页面，没有提前暴露 break 以外的 VMA。原 `map_with_permissions_mode_classified`
与 `apply_populate_area` 持有该 MM 的独占元数据锁，通过现有匿名分配、零填充、PTE/slot/rmap
发布、回滚和 TLB receipt 完成映射；不另建堆页缓存或复用已撤销的虚拟地址内容。

来源依据为 [Linux v6.12 sys_brk](https://github.com/torvalds/linux/blob/v6.12/mm/mmap.c)。
Linux 普通增长保持按需路径，本候选会让新页更早驻留，因此 RSS、mincore 驻留、分配延迟
与内存压力可能不同；不能将其描述成默认 Linux 驻留策略。返回值、权限与字节内容仍须对照。

### 21.2 失败与验证

预填充遇到 NoMemory 时，只有原事务已回滚且 MM 没有 NeedsRepair 才重新执行原按需映射，
避免把可选预取的物理内存不足变成普通增长失败。PublishedPendingTlb 不重试，仍由现有
receipt 和对应 break 接管；其他错误原样返回。最多 64 个基页限制单次持锁工作和多余驻留量。

先构建并用完整 BuildStorm 筛选，再在保留候选前运行已有直接 brk 系统回归、MM/COW/撤销
回归及确定性的预填充回滚证明。不新增只验证 feature 常量或固定阈值的测试。额外驻留和
持锁尾延迟是明确代价，无收益时移除该可选路径。

## 22. 单映射页的内联反向映射

第二十一轮减少常见私有页的 rmap 存储分配。重新去掉 ELF 的 `$x` 和 `.L` 标签解析全部
27971 条 timed 叶 PC 后，allocator alloc/dealloc 分别出现 1328、1223 条样本，原符号输出中的
458、418 条遗漏了同一函数内映射标签覆盖的位置。重新解码严格核对 30061 条原始记录、
trace 首项、时间窗口与 EOF，证据为 `resolve-asm-leaves.py` 和 `asm-inclusive-leaves.json`。
这仍是有 TB 机会偏差的内核采样，不表示墙钟占比；user_copy 只出现 27 条，不据此改复制汇编。

### 22.1 单一键集合与升级

`RmapEntries.keys` 由私有 `RmapKeys` 表示：初始 `Inline(None)` 可直接保存首个
MappingSlotKey；多个映射或并发预留超出容量时，在现有锁外准备 Vec，锁内复制当前键后升级为
Heap。已有键、未消费 reservation、graph lock、mapping_refs 计数和 slot 状态转换均不变。
不是增加第二份 rmap，也不从 PTE 反推另一个 owner；fork 和 COW 继续消费同一图发布协议。

### 22.2 容量与回收

`prepare_replace` 仍把全部在途 claim 算入 required，禁止后来的 fork 消耗前一个 claim。
升级时的旧 heap storage 交给原 MappingGraphReservation.displaced，在调用者释放 PTE/graph
守卫后回收；Inline 只含 Copy 键，无需释放。Heap 不在缩小后自动退回 Inline，避免锁内析构
和已有容量被撤回。新类型保持在现有 objects 模块内，与 reservation 生命周期共同维护，
不在这次性能实验中拆分整个 PageObject/MappingSlot 协议。

替代方案为继续给每个页分配 Vec，或引入通用 small-vector 依赖与可失败增长接口。
本轮只需要一个键和已有 Vec，因此使用少量私有操作表达这个存储边界，不增加公共 API、
unsafe、锁顺序或磁盘格式。冻结 ELF 显示旧 PageObject 为 88 B；构建后检查新布局及 slab
档位，结合原并发预留、共享、fork、COW、lazy-free 和回滚测试以及完整编译决定是否保留。

## 23. 撤回策略快照共享

第十七轮为 888.58 s，第十八轮为 898.34 s，均未形成足以支持新共享表示的独立收益。
在第二十一轮的 250 项内核测试及所选 Starry 标准库验证通过后，恢复这两轮之前的
`backend/{mod,cow,file,linear}.rs`，保留第八轮及以前的有效路径。`MappingOperation` 重新按值
保存策略；新的有界堆预填充与 rmap 内联独立于此表示，继续单独验证和测量。

## 24. 复用分配器外层排斥范围

第二十二轮保留默认全局 heap gate 与全部 per-CPU slab 锁，只让使用量更新复用已经存活的
IRQ/preemption 排斥范围，避免每次 alloc/free 额外创建一组执行上下文 guard。
本轮同时使用撤回无收益策略共享后的来源，结果不用于分别估计两者的贡献。

### 24.1 字节与页分配

字节分配在原 retry 闭包内先取得 heap gate，成功后在 guard 释放前取得同一 `usages` 的
raw spin guard 并计数；释放按相同顺序完成。页与 DMA32 路径把原 `PreemptIrqSaveGuard`
保留至计数结束，buddy 元数据锁在 backend 返回时已经释放。失败仍在释放所有 guard 后
进入原有有界 reclaim，不在 callback 中持有 allocator 或统计锁。

没有移除统计锁、降低计数精度或增加另一份计数；`usages()` 继续在原锁下返回完整快照。
使用 raw 入口的每个位置都有词法可见的外层 guard，raw guard 先析构，外层 guard 后恢复
原 IRQ/抢占状态。新增嵌套顺序为 heap gate → usage，统计 getter 不取得 heap gate，
没有 usage → heap 的反向路径；backend/日志回调结束后才取得 usage guard。

### 24.2 安全边界与验证

没有把 per-CPU slab 的 lock_irqsave 换成 raw：`BuddySlabIf::slab_pool()` 是公开安全接口，
外部安全调用可以绕过 GlobalAllocator facade；不能只依据本仓库当前调用点假设它总有外层排斥。
统计锁不同，它是私有字段，raw 操作所在方法持有本地的确切 guard，跨 CPU 互斥仍由原锁负责。

另一个方案是拆分统计所有者，并让 snapshot 同时取得 heap 和统计锁；它增加 getter 的锁依赖，
还可能改变 backend 日志期间查询统计的可重入性，因此本轮不采用。新增 unsafe 只调用原有
RawSpinLock::lock_raw，没有新的裸指针、资源生命周期或公共接口。合入前仍须领域人员审查。

关键验证先用原 ArceOS SMP4 memtest 覆盖本地/跨核分配释放与对齐，再做 ax-alloc 定向 Clippy、
竞赛内核构建和完整 BuildStorm。只有实际结束的测试写为通过；实验配置不开采样探针。

## 25. 堆预填充回退证明

复用原 brk 系统用例在第二十二轮冻结内核上运行，77 项检查通过，扩展 MM、四条解释器
入口和两种 32 页可执行映射也通过。原始 C 代码经原 CMake 项目编译，注入后逐字节比较
实际镜像中的二进制；成功同时要求程序退出为零，测试失败 marker 传播到 xtask。

### 25.1 事务故障与内容隔离

内核测试 `heap_prefault_rollback_preserves_lazy_growth_and_child_contents` 先让真实小堆增长
完成预填充并写入内容，fork 后缩小父堆，再利用已有 `fail_next_commit_before_publish`
让下一次预填充事务确定性失败。它要求回退完成 lazy VMA 与精确 break 发布，只推进一个 epoch，
且没有遗留 PTE 或 MappingSlot；随后首次写缺页必须得到零内容，子进程保留原字节。

### 25.2 缺陷敏感度

临时去掉 NoMemory 回退而保留原 population 和回滚时，同一输入应在明确的 lazy-growth
断言失败；恢复后运行完整内核测试。该红绿验证记录单独保存，编译失败或未执行目标用例
不能作为预期失败。测试仅在候选 feature 的真实 axtest 构建中运行，不用 host fake MM 替代。

## 26. 合并有效候选

有界堆预填充第二十轮为 871.79 s，较第十九轮 896.99 s 缩短约 2.8%。第二十一轮叠加
单键 rmap 为 879.43 s，没有进一步收益，因此恢复原 rmap 存储。Zba/Zbb/Zbs 代码生成
也未形成独立收益，删除专用配置；堆配置回到默认 ISA，并新增对应 LA64 堆预填充配置。
原始参数和冻结产物仍可从各轮日志目录复核，不能用现在的配置内容解释旧冻结内核。

### 26.1 回退与内存证明

第二十二轮冻结内核的 brk 77 项、MM 转换、四条解释器路径及两种 32 页可执行映射通过；
RV64/LA64 SMP4 memtest 及 ax-alloc 5 项 Clippy 通过。预填充回退新用例在去掉回退时，
明确报出 optional prefill failure must preserve lazy heap growth 并由 xtask 传播失败；
恢复源码后完整 251 项内核测试通过，来源摘要恢复记录为 `heap-fallback-source-restored.json`。

### 26.2 Linux 对照限制

原 brk C 用例在 Linux 6.12.116 为 76 pass、1 fail，失败是第 475 行把 RLIMIT_DATA
增加一字节就应允许增长的断言。Linux 串口同时报告 VmData 16384 超过 limit 9033：
除精确字节检查外，跨页增长还经 `do_brk_flags` → `may_expand_vm` 检查页级 VMA 预算。
[Linux v7.1 的 do_brk_flags](https://github.com/torvalds/linux/blob/v7.1/mm/vma.c)
也保留该检查，不能简单归因为版本不同。

Starry 已有初始堆 VMA 与预算策略并不完全等同于该 Linux 输入，故保留原用例与失败记录，
不放宽断言或给 Linux 启用 ignore_rlimit_data。本轮不修改既有 RLIMIT_DATA 实现；
77 项 Starry 通过不能证明完整 Linux 一致性，最终兼容性说明须保留这一限制。

## 27. 编译器内联预算

第二十四轮通过 `BuildInfo.rustflags` 既有入口提高 LLVM 的普通内联与 inline-hint 预算，
尝试减少执行上下文与小型策略函数的调用成本。配置独立保存为 RV64 heap-inline，
不改变默认配置、用户态工具链、目标 ISA、栈保护、帧指针或共享状态协议。

### 27.1 方案边界

复用现有构建参数比修改 crate_interface 宏或给共享方法批量添加 inline(always) 更小，
也不会改变弱符号覆盖关系。替代方案是保持默认预算，或逐个函数调整；前者作为第二十三轮
对照，后者只有在具体调用点证据充分时再考虑。预算来自当前固定工具链可接受的 LLVM 参数，
增加内联可能扩大代码和指令缓存压力，不能仅凭函数调用减少判定有效。

### 27.2 保留条件

先冻结构建产物与配置，核对 text 大小及原防护参数，再运行无采样的完整 BuildStorm。
若没有足够收益则删除实验配置；若保留则在最终候选上运行关键系统用例，防止仅凭编译成功
推断行为正确。该配置不增加持久状态，撤回只需重新选择默认 heap-prefault 配置。

## 28. 匿名映射对齐偏好

第二十五轮关注大页可用率：已有 THP 故障处理只在 VMA 内存在完整对齐 2 MiB 区间时生效，
而非固定地址搜索默认只要求基页对齐。复用 `sys_mmap` 与 `find_mapping_start`，通过默认关闭的
`venuos-thp-aligned` 先找 2 MiB 空洞，再回退基页空洞；不改变实际映射长度或增加用户可访问范围。

### 28.1 语义与替代方案

[Linux v7.1 的 __get_unmapped_area](https://github.com/torvalds/linux/blob/v7.1/mm/mmap.c#L763-L813)
对无 hint、长度按 PMD 对齐的匿名映射选择 THP 放置。
本轮只覆盖普通私有匿名、原 addr 为零、长度为 2 MiB 整倍数且进程 THP Enabled 的请求。
MAP_FIXED、FIXED_NOREPLACE、显式大页、文件及共享映射保持原入口；非零 hint 仍优先使用原 hint。
只增加地址选择偏好，不保证物理大页分配成功，原 THP 基页回退与 MADV_NOHUGEPAGE 继续生效。

保持原搜索作为对照；强制所有匿名长度按 2 MiB 舍入会扩大可访问区间，故不采用；
在缺页时才改变虚拟地址无法保持用户指针，故在既有 mmap 选择边界实现。没有新状态所有者、
unsafe、锁或持久格式，原 MM mutex 保持查找与发布间排斥，失败不发布任何 VMA/PTE。

### 28.2 验证与回滚

放置层用真实 MemorySet 覆盖较大对齐优先与仅基页空洞可用时的成功回退，原 hint 与耗尽检查保留。
真实 THP 页表、fork、部分保护/撤销和失败回退由原内核及 mm-transition 用例验证。
本轮先单独与第二十三轮比较，不叠加内联参数；只有完整编译收益足够才保留，并补关键系统检查。
可通过切回 heap-prefault 配置完全关闭该偏好；合入前仍需内存领域人员审查。

## 29. 固定 CPU 范围的基址读取

冻结第二十三轮 `context_preempt_enter` 汇编包含多次 `fence r,rw`，来源为 RISC-V LinuxCurrent
读取 TP 的 ExecutionContextHeader 后，经 `raw_cpu_binding` 对绑定代际执行两次 Acquire。
普通无锁观察者需要该协议，但 `with_cpu_pin` 和 `with_current_cpu_area` 的 unsafe 调用方已经
用 IRQ/抢占范围阻止迁移；不得在它们的回调中显式切换执行上下文。

### 29.1 独立同步与生存期

CPU 区在 install_cpu_area 前完成初始化，终身固定；绑定由当前 CPU 的 switch prepare 设置，
先写 cpu_area 并发布 Bound，再由 commit 写架构 current 来源。入队/调度同步保护 incoming 对象，
本地 IRQ/抢占范围阻止正在执行的 current 在读取之间解绑。当前固定 CPU 观察只读已有两个
原子字段，Relaxed 不发布其他数据；不允许据此减少 bind/unbind 的 Release/Acquire 协议。

普通 public cpu_area_base、raw_cpu_binding、未固定 current 的迁移重试以及 switch epoch 验证
完全保留。新的私有 unsafe accessor 只在当前上下文被固定，或测试独占 header 时使用。
不缓存第二个 CPU base，不增加可变副本，不改变 header/汇编偏移、sscratch 或 TP 所有权。

### 29.2 真实架构差异

| 目标 | 当前 CPU 来源 | 固定范围实现 |
| --- | --- | --- |
| RV64 LinuxCurrent | TP header 的 cpu_area | 已固定 header 的 Relaxed phase/base 观察 |
| RV64 kernel TLS | sscratch | 复用原寄存器读取 |
| LA64 | r21 与 KS3 一致性检查 | 复用原读取及失配终止 |
| ARM64 | EL1/EL2 对应 TPIDR | 复用原异常级检查与读取 |
| x86_64 | GS 相关运行期布局 | 复用原实现 |
| host-test | 线程局部模型 | 复用原模型，不冒充 RISC-V 硬件证明 |

### 29.3 最小实现

既有私有 ArchitectureRegisterBackend 增加固定范围 base 读取的默认方法，调用已有 imp 读取；
只有 RISC-V 覆盖，不在上层 pin 调用者散布架构判断。register 提供私有 unsafe current_area_pinned，
用同一 base 非零/对齐检查构造原 CpuAreaRef。with_cpu_pin 与 current_cpu_area_base 通过该入口；
原未固定 current_area 不变。停止上提到寄存器读取能力，不新增 trait、泛型状态或运行期 dispatch。

### 29.4 替代方案与风险

维持旧协议作为性能对照；全局削弱绑定协议会影响迁移观察者，故不采用；再保存每核 current
或 base 副本会创建第二个事实来源，故不采用。风险是一个错误的调用方没有实际阻止迁移，
或 accessor 被复用于正在被远程改绑的任意 header；用私有 unsafe 入口、局部证明和现有迁移
测试约束。现有 unsafe CPU-pin 契约仍必须审计，测试不能替代合入前领域审查。

### 29.5 验证与回滚

增强现有 stable_binding_matches_only_the_published_area，证明独占 header 在绑定/解绑前后的
pinned 与稳定读结果一致；原迁移中断夹具保留。cpu-local 全目标 Clippy 与 std 测试覆盖公共
默认契约，实际 RV64 LinuxCurrent 及 ArceOS TLS 的预占、Fair、SMP4 memtest 覆盖寄存器模式与调度。
完整 BuildStorm 用默认 LLVM 内联预算单独比较，反汇编核对固定路径屏障消除。
可还原 cpu-local 四个源文件撤回，不涉及用户或磁盘状态迁移。本轮测试状态单独记录，不能把旧内核通过当作新 CPU 路径已通过。

## 30. 六十四页只读预映射

第二十七轮把已有 resident-only 邻页批次增加一个默认关闭的 64 页选择，与第二十六轮相同
CPU 路径比较。窗口由 128 KiB 扩至 256 KiB，尝试减少只读编译器映射的陷阱、MM 锁和
epoch 事务次数；不增加可访问范围、不改 VMA 权限，也不让可选邻页发起 I/O。

### 30.1 所有权与容量

`CachedFile::pin_read_page_window`、COW 准备和 `fault_around_window` 的位图改为 u64，
默认 8 页及原 wide 32 页选择不变。新增 `venuos-fault-around-64` 选择 64 页。
`CachedReadNeighbours` 保持 i8 相对偏移，最大距离 63 可表示；后端借用数组与共享缓存
发布上限同步扩至 64。页号仍为 u32，与位图宽度独立，不改文件页索引格式。

没有新的缓存、页所有者或并发协议：每个 PageObject、MappingSlot、provider share、PTE
preimage、epoch 及 TLB 取消继续由原准备/发布/回滚边界负责。缓存索引锁内仍禁止分配、
I/O 与任意回调，所有准备在锁外完成。批次增大使准备内存与 IRQ 关闭时长上限增加，
完整编译没有足够收益时撤回；不扩到 128 页，先选择原生机器字位图的有界方案。

### 30.2 证据与回滚

增强原缓存映射测试的最高位、完整批次、EOF 与非法 slot 证明，仍检查邻页无额外 I/O
及 pin 排除 truncate。既有 executable-cache 系统用例扩到 64 页，覆盖旧内容退出后同 VA
重映射的新代码；原批次取消与所有权测试继续复用，不另建实例清单测试。
最终候选再执行相关 Clippy、标准库和内核检查；每轮只记录实际完成的状态。
回滚删除 64 页 feature/config 并恢复原位图边界，无磁盘或用户状态迁移，合入前需领域审查。

## 31. 组合筛选状态

第二十三轮合并候选为 RV64 888.56 s、LA64 604.65 s。第二十四轮提高内联预算为 RV64
863.80 s，但 text 从 8,069,445 B 增至 14,270,173 B；第二十五轮匿名放置偏好为 878.92 s，
第二十六轮固定 CPU 读取为 875.84 s。以上均为官方脚本、开发准备盘的单次筛选，没有采样。
准备盘保留未启用的 Cargo shim，因此最终结论仍需原始官方盘、私有冷副本与串行同核对照。

### 31.1 功能证据

第二十五轮 RV64 252 项和合并候选 LA64 256 项内核测试通过；第二十六轮 CPU Clippy
13 项、绑定模型 28 项及 RV64 真实嵌套抢占、SMP4 memtest 和 Fair 空闲唤醒通过。
受影响宿主测试首次遗漏本地 sfdisk PATH 时为 18/20，原失败记录保留；恢复已有过程局部
包装器与 mkfs 配置后 20/20 通过。CPU 包不在 std 允许列表，因此其绑定模型另用正式
`cargo xtask cross-test --arch riscv64 --package cpu-local --features host-test --lib` 执行，
不把消费者测试成功写成 CPU 自身测试已被选择。

### 31.2 六十四页与组合

第二十七轮 Clippy 115 项、所选宿主组件 17/17、RV64 内核 252 项及冻结内核的两种 64 页
可执行重映射通过，同一 CMake 二进制在 Linux 6.12.116 也通过。注入后 dump 比对实际字节，
源码与二进制摘要保存在冻结测试 manifest；QEMU 结果不证明实体多核指令缓存一致性。
第二十七轮为 875.84 s，与第二十六轮相同，没有独立收益；第二十八轮为 864.04 s，仅组合现有 CPU 与内联配置，仍使用 32 页窗口，
且沿用已扩为 u64 的缓存接口，不能把它与第二十四轮之差全部归为 CPU 改动。

## 32. 抢占退出常见路径布局

冻结第二十三和第二十六轮的 `exit_lock_preempt` 均为 432 字节，包含普通计数退出与最终 pending
调度准备。热路径采样支持检查该函数，但不把样本比例换算为性能收益。仅希望减少普通退出的
调用和栈寄存器保存，不改变任何抢占语义。

### 32.1 原子与所有权保持

`finish_preemption(token)`、正深度、pending 保留深度一及 epoch/token 身份完全不变。
IRQ-return 的原断言仍在消费 token 前执行；只有返回真实 PendingPreemption 的路径才移动该
线性对象至私有冷函数，由同一段原代码取得 IRQ 状态、声明 scheduler baton、release pending、
必要时调度并恢复原中断状态。无新锁、原子、unsafe 或公共 ABI；异常与致命错误仍沿原路径。

### 32.2 替代与验证

不实现作为第二十六轮基准；全局提高内联预算为第二十四、二十八轮对照，但会明显增加代码量。
采用 `#[inline]` 小型退出与 `#[cold]` pending 函数，不复制或跳过原调度协议；不同时改变
PreemptionState 的 CAS/RMW 算法，避免混合安全证明。需要原嵌套抢占、Fair 唤醒、SMP4 memtest
和 LLVM 产物/完整 BuildStorm 证明；宿主算法测试不能替代真实调度。合入前仍需领域审查。

## 33. 已关闭文件的登记保留

第三十轮核查到 `register_cached_file` 每次登记均调用严格清理，最后一个 VFS 与映射所有者退出后，干净页缓存可在下一次打开其他文件时释放。宿主 CPU 时间采样显示 QEMU 翻译块查找与用户代码执行占据较多时间，因此试验保留现有缓存身份能否减少跨编译进程的读入和翻译；收益尚未证明，不从样本比例推算耗时。

### 33.1 现有所有权的有界延长

默认关闭的 `ax-fs-ng/venuos-cache-retention` 只让登记时的清理在 registry 总长度达到 128 后停止。登记后最多再加入一个项目；外部拥有或脏文件原本即可超过此数，扩展并不强制删除这些项目。严格清理、显式写回后的清理、ext4 orphan 清理和卸载继续使用零保留目标，避免阻塞 inode reaping。文件页继续由既有 `try_evict_clean_pages` 在压力下回收，不保留被回收的物理页，不引入第二份身份表、访问计数或 LRU。

`CachedFileRegistry` 的 registry → inode index 顺序、try-lock、引用数与脏页双检查、锁外析构均保持。缓存身份仍由 inode 弱索引唯一化；写入、truncate、打洞和映射失效沿原 `CachedFileShared` 状态更新。可能增加驻留页与 backing FileNode 存活时间；有界文件数不等于有界总页数，因此内存压力回收是必要依赖。显式同步可能清空收益，但不绕过同步换取性能。

### 33.2 验证与撤回

不实现为第二十八轮；扩大 rsext4 inode metadata cache 已在第十六轮无收益撤回，不能替代这里的页缓存生命周期。新建常驻文件表会重复所有权，因此仅扩展现有清理目标。进程内真实缓存测试证明保留上限、压力逐页回收和严格清理最终释放；原重开竞争、写后关闭、unlink 与卸载测试保持原判定。完整 BuildStorm 使用第二十八轮的内联和 32 页配置，并包含第二十九轮冷分支布局，再开启本特征；组合差异不能全部归为缓存收益，无收益则撤回。原始官方盘串行对照另行记录，合入前仍需领域审查。

第三十轮启用保留特征的 RV64 qemu-user 组件测试 252/252 通过，涵盖真实文件系统镜像、重开竞争、脏页、unlink、卸载及新增有界清理证明；x86_64 尝试缺少 qemu-user，原失败记录保留。Clippy 受影响两个软件包的任务矩阵全部通过。第二十九轮完整编译为 868.29 s，较第二十六轮约快 0.9%，单轮不能视为稳定收益。

## 34. 缺页计划复用不可变 VMA 条目

后续候选准备缩小 `PageFaultPlan` 的按值载荷。当前计划先取得 `Arc<VmaEntry>`，再克隆 snapshot 与整个 `MappingOperation`，然后丢弃原条目；后端包含文件来源与多个引用，计划跨 prepare/apply/cancel 返回时也会复制这些字段。已有两次增加 Arc 层的实验没有稳定收益，因此本轮复用已经存在的条目所有权，不分配新的共享对象。

### 34.1 计划生命周期

计划持有原查询返回的 `Arc<VmaEntry>`，通过私有 `operation()` 借用同一个不可变 operation。prepare 与取消仍可在 MM 锁外使用稳定后端；apply 仍逐项核对 epoch、PTE preimage、当前 VMA 权限、包含范围及 mapping identity，不以旧条目仍存活作为发布依据。成功发布时当前 VMA root 保留该条目或等价后端，原计划被消费；过期计划和准备失败按原外层取消路径释放。快照额外存活到计划结束，但无新可变状态、锁、回调协议或用户可见权限。

批量 apply 需要跨可变 leaves 访问稳定 operation 时，仅复制首条计划已持有的 entry Arc，避免重新按值复制 operation。所有页、pin、provider、map deposit、retired owner 与 TLB 义务继续由原对象负责，不把 VMA 引用当成页框所有权。

### 34.2 验证与撤回

复用既有 stale prepared fault、MM pin epoch 重试、fork/COW、THP fallback、批量取消与可执行重映射证明；这些测试检查实际 PTE、内容、所有权计数和回收，不能由类型大小断言替代。不新增只检查 Arc 个数或字段布局的测试。先执行定向 Clippy 和实际内核测试，再用冻结完整编译与第三十轮比较；当前原始官方盘串行对照运行期间不启动构建或测试。补丁最初暂存于本地证据目录；第三十八轮实际启用并完成两架构回归后，因无独立性能收益恢复原按值计划，结果见第 44 节。若收益不足，恢复计划的按值 operation 即可撤回，无持久状态迁移；合入前需领域审查。

## 35. RISC-V 链接松弛候选

第三十一轮先独立试验链接策略，缺页计划补丁暂存以免混合因果。当前 `BareKernelLinkMode::Pie` 固定 `--no-relax`。初版按字节统计未区分 Image header 中的数据，已不作为完整指令数量证明；最终改用 LLVM 反汇编核查调用形态，静态机会仍不能当作动态调用频率或耗时预测。

### 35.1 代码生成与启动边界

独立 `build-riscv64-qemu-heap-relax.toml` 在第三十轮组合上添加 LLVM `+relax` 和最终链接 `--relax --no-relax-gp`，明确不启用全局指针松弛；nightly 附带 rust-lld 帮助确认后者默认关闭。原 PIE、lp64d、RV64GC、强栈保护、DWARF 和帧指针保留。`someboot::arch::riscv64::entry`、`trap.S` 与 `trap_tls.S` 的 GP 初始化已有局部 `.option norelax`，不改入口、用户 TP/sscratch 或加载器重定位算法。第三十轮 ELF 无 PT_TLS，实际产物还须检查动态重定位类型与 Image header，不能只凭配置断言启动契约成立。

LLVM [23.1.0 的 RISC-V linker relaxation](https://github.com/llvm/llvm-project/blob/llvmorg-23.1.0/lld/ELF/Arch/RISCV.cpp) 只在相应 relocation 与距离条件满足时缩短调用；`BuildInfo` 的 extra rustflags 在默认参数之后追加，但最终命令和反汇编仍需核对。选用工具链既有能力，不修改默认 target JSON 或全局链接策略。

### 35.2 QEMU 限制与验证

[QEMU 10.0.2 的 trans_jalr](https://github.com/qemu/qemu/blob/v10.0.2/target/riscv/insn_trans/trans_rvi.c.inc) 经 lookup_and_goto_ptr；直接跳转也受 [translator_use_goto_tb](https://github.com/qemu/qemu/blob/v10.0.2/accel/tcg/translator.c) 的同客户机页限制。因此不能声称松弛后所有近调用都能直接链接，也不能从宿主 helper_lookup_tb_ptr 样本推算加速。不同页上的 JAL 仍可能需要查找，收益必须以完整编译确认。

先检查产物相对调用、GP/TP 引用、PT_LOAD 和 RELA，再执行真实 SMP 启动、原内核/MM/kprobe 回归及冻结 BuildStorm。无收益或启动/重定位约束失败就删除此独立配置，保留默认 no-relax，不用放宽错误检查维持候选。实际构建完成，Image header 与仅 R_RISCV_RELATIVE 动态重定位检查通过，但 SMP8 启动只到内核 banner，超过 200 秒仍占用单核、没有文件系统读取进展，未进入 BuildStorm。已终止该候选并撤回独立配置；未产生性能分数，当时未定位根因；后续真实寄存器与最终机器码已在第 45 节确定为陷阱入口的零页松弛，并给出局部修复。Rust 对 +relax 还提示后端开关未稳定，未添加任何警告抑制。默认 no-relax 保持不变。

## 36. 原始 IRQ 保存的共同能力

第三十二轮只合并 `local_irq_save_and_disable` 的一次状态读取和一次关闭操作。固定 QEMU 10.0.2 `trans_rvi.c.inc` 的 `do_csrr`、`do_csrw` 和 `do_csrrw` 都进入 `do_csr_post` 并退出 TB 主循环；源码由 GitHub Contents API 按 tag 取得，摘要随本地证据保存。宿主完整 CPU 采样中的调度上下文和 allocator 热点支持研究此路径，但不把 CSR 数量直接折算为墙钟收益。

### 36.1 原语与兼容边界

新增 `ax_cpu::interrupt::save_and_disable_irqs() -> bool`，只返回之前的全局 IRQ enable 状态并使它关闭，不登记调度器 guard，也不改变 source mask、NMI、preemption word 或 token 布局。当前架构选择仍集中于 `arch::current`；共同入口对 RV64/LA64 使用各自私有原语，对 A64/x86 复用原 read+disable 组合，不引入动态分派或只有形式意义的 trait。

RV64 用读取并清除 SSTATUS.SIE 的单条 CSR 指令，LA64 用 CRMD.IE mask 的 csrxchg。asm 必须保留 compiler memory clobber，不能声明 nomem。[Linux v6.12 RV64 irqflags](https://github.com/torvalds/linux/blob/v6.12/arch/riscv/include/asm/irqflags.h) 与 [LA64 irqflags](https://github.com/torvalds/linux/blob/v6.12/arch/loongarch/include/asm/irqflags.h) 提供固定语义对照。runtime 只把 bool 编成原来的 LocalIrqState 0/1，host-test 分支保持原样。restore(false) 仍明确关闭 IRQ，避免擅自增加“调用方从未临时打开 IRQ”的安全前提。

四个后端的共同结果是原全局 enable 状态与关闭后的 IRQ 门禁，真实寄存器差异只由架构拥有。共同函数作为组合能力，原生交换作为部分架构能力；runtime 继续拥有恢复 cookie。没有泛型消费者或额外关联类型需求，因此使用现有当前架构命名空间与自由函数，不引入 trait。

| 后端 | 原始全局位 | 保存并关闭 | 当前恢复策略 |
| --- | --- | --- | --- |
| RV64 | SSTATUS.SIE bit 1 | 单条 CSR read-clear | 原 runtime bool 分支 |
| LA64 | CRMD.IE bit 2 | 单条 masked exchange | 原 runtime bool 分支 |
| A64 | DAIF.I bit 7，反向 enable | 原 read + disable | 原 runtime bool 分支 |
| x86_64 | RFLAGS.IF bit 9 | 原 read + disable | 原 runtime bool 分支 |

后两者的共同组合只维护一份；前两者覆盖不修改任何其他状态位，不在 runtime 中引入架构条件分支。暂不迁移已有条件式 IRQ 观察或 bootstrap/SATP 探测，以免混入另一项优化。

### 36.2 状态观察与验证

另一个可分离步骤是在 `enter_lock_preempt` 已确认 IRQ 关闭后，使用单个 CpuPin 闭包复制 RuntimeGuardState 并查询 hardirq，保持原短路表达式。该范围禁止分配、阻塞和 IRQ 恢复，IRQ 排斥防止迁移与普通中断重入；只返回 bool，不让借用逃逸。不能同时修改 PreemptionState CAS 或 pending/baton 协议。第一步先独立验证，第二步收益不足时不扩大改动。

实际实现前核对所有架构对应的原始位、错误和恢复语义；实现后对受影响包执行 Clippy 矩阵，并复用真实 RV64/LA64 SMP guard、Fair、memtest 与 timer 证明。既有 `dropping_multiple_pte_stripes_restores_irq_state` 已在真实内核中检查外层开启、嵌套关闭、零长度与最终恢复，直接复用，不重复新增状态实例测试。产物反汇编应确认 CSR 合并，但其数量不是功能测试。第一步 ax-cpu 与 ax-runtime 合计 69 项 Clippy 组合通过，RV64 真实 SMP4 内核 252 项、ArceOS RV64 抢占/Fair/定时器及 LA64 SMP4 memtest 全通过。最终 ELF 的 LocalIrqState 保存入口由原 csrrs+csrrc 缩成 csrrci，帧指针前后缀仍在；完整性能结果仍在运行。第二步另作为第三十三轮验证。独立领域审查仍在合入前完成，无磁盘状态或用户 ABI 迁移。

## 37. 原始盘同核校准

关键检查点使用原始官方 RV64 磁盘，各自验证摘要并复制到私有镜像，保持同一 FD/mincore 映射完成两次零驻留检查。停止其他自身构建、测试和采样后，MossOS 与冻结第三十轮按顺序运行；vCPU 均绑定 `[90,92,94,96,98,100,102,104]`，模拟器线程均为 `[106,108]`。运行后内核、QEMU 和私有原盘摘要复核完成。

### 37.1 当前结果

MossOS 为 740.12 s，Venuos 第三十轮为 852.14 s，双方 toolchain、minibuild、完整编译和脚本退出判定均通过。RV64 仍慢约 15.1%，尚未达到目标。这里仅有一组顺序对照，不能宣称三轮稳定性，也不与带采样结果混算。第三十轮同时含冷分支布局、内联与缓存保留，不能把相对早期候选的全部变化归因于缓存保留。

### 37.2 输入追溯

本地证据目录为 `logs/mossos-20261123/paired-official-rv64-{moss,venuos30}-a/`，包含完整 console、host.tsv、affinity、冷驻留检查、官方 judge 和冻结输入清单。Moss 原始盘来源清单已删除历史模板继承的 Venuos build_config，并以独立 Moss 工作树、补丁摘要和实际 kernel-rv 二进制重新校正来源；启动字节没有改变。Venuos 冻结文件逐个等于完整 xtask 退出后的最终 release 产物，复核凭据单独保存。后续继续在此基线之上优化；LA64 原始盘配对尚未完成。

## 38. 既有 IRQ 排斥中的 guard 观察

第三十三轮仅修改 `enter_lock_preempt` 的 IRQ 已关闭分支。原实现的初次 IRQ 检查之后，`read_state` 与 `with_current_cpu_pin(in_hard_irq_on)` 又各自观察中断状态；这些内部函数仍须保护其他调用者，本轮不修改它们的通用行为。

### 38.1 稳定事实的局部复用

在初次确认 IRQ 关闭后，一个不逃逸的 CpuPin 闭包复制当前 RuntimeGuardState，并按原短路表达式判断普通 owner 或 hardirq owner。闭包不分配、不阻塞、不恢复 IRQ，硬件排斥保持 CPU 与 guard 写者排斥；pin 及借用均不逃逸，只返回 bool。当前绑定仍由原 cpu-local 校验，不把未知状态当成 owner。既有强 owner 仍返回 None token，其余情况仍调用同一 enter_preemption。

没有新的可变状态或同步顺序；preemption 原子算法、计数、pending、scheduler baton、退出与中断恢复完全不变。该局部 unsafe 使用与既有 with_current_cpu_pin 同样的 IRQ 排斥前提，不能推广为可在 IRQ 开启时调用的入口。

### 38.2 验证和撤回

以冻结第三十二轮为基准，继续使用相同原始官方盘与 heap-retain 配置，独立测量本步。复用原嵌套 IRQ/PTE stripe、抢占、Fair 唤醒、定时器和 SMP memtest；第三十二轮通过不自动算本轮通过。runtime 29 项 Clippy 组合已通过；相同配置首次 ktest 出现第 40 节的 JAL 链接越界，修复后真实 RV64 252 项、RV64 抢占/Fair/定时器和 LA64 SMP4 memtest 全通过。性能仍待完成。`in_hard_irq_on` 最终只通过 CpuPin 对 `IRQ_CONTEXT_DEPTH` 做 Relaxed 观察，不进入 dispatcher、阻塞或恢复 IRQ。继续完成真实运行检查，再评估完整编译耗时；没有足够收益或边界失败就恢复原分支。合入前需独立领域审查，无用户或磁盘状态迁移。


## 39. 既有分配器对照

第三十四轮通过独立 `build-riscv64-qemu-heap-retain-tlsf.toml` 在第三十三轮组合并应用第 40 节陷阱远跳修复后选择已有 TLSF，不修改分配器实现。完整宿主采样中 GlobalAlloc、PercpuSlab 和上下文 guard 都是内核热点，先比较既有后端，避免未经测量就引入另一套分配缓存。

### 39.1 选择与所有权

`starry-kernel/tlsf` 转发到 `ax-alloc/tlsf`，`memory/ax-alloc/build.rs` 在同时启用默认 buddy-slab 时优先选择 TLSF；此规则已经存在。`tlsf_impl::GlobalAllocator` 仍用原 inner 锁管理页和字节分配，保留精确 used_bytes、Usages、NoMemory 回收重试及所有释放路径。没有新接口、unsafe、锁顺序或持久状态；不同时修改 accounting 锁或内联预算。

### 39.2 证据边界

先以完整官方原始盘编译检查吞吐、内存峰值与资源耗尽；开发筛选使用冻结产物，宿主缓存可能温热，不代替最终冷盘同核比较。若候选有效，再在该后端执行真实 SMP memtest、内核 MM/堆回退和 fork 回归。第三十四轮原始盘开发筛选通过，耗时 845.69 s，慢于第三十三轮 buddy 的 835.98 s；QEMU RSS 峰值为 4,190,367,744 字节，buddy 为 2,887,389,184 字节。两者为同核、顺序开发筛选，不能作为冷盘最终对照，也不能把全部差异单独归因于后端。没有取得净收益，已撤回独立 TLSF 配置；冻结产物及历史配置保留在提交 96c5a36 与本地日志，默认 buddy-slab 不变。


## 40. 陷阱远跳的链接回归

第三十三轮生产镜像完整构建并启动，但相同 heap-retain 内联配置的内核测试链接失败：`riscv_trap_handler` 距离为 1,188,804 字节，超过 R_RISCV_JAL 的 ±1 MiB。原始失败记录保留在 `logs/mossos-20261123/ktest-round33-rv64.log`；不能将尚未运行的测试写成通过，也不能降低内联预算来掩盖此配置的缺陷。

### 40.1 最小修复

两个运行期 `trap.S`/`trap_tls.S` 的内核分支都已保存全部 GPR，并把 `.Ltrap_return` 写入 ra；改用标准 tail 的 AUIPC/JALR 组合，可跨越 JAL 距离且不覆盖 ra。RV64GC 的 t1 已保存在 trap frame，Rust 调用约定也允许修改它；返回仍由原恢复片段还原。只修改这两个跳转，不改变用户返回、scratch 所有权、现场布局、指令缓存屏障或全局 no-relax 策略。原始语义依据为 [RISC-V 汇编手册 Function Calls](https://github.com/riscv-non-isa/riscv-asm-manual/blob/27d6e9e67e6d713327e8bed43ab4fede1d00fb32/src/asm-manual.adoc#function-calls)。

### 40.2 红绿验证

以同一失败配置重新执行 `cargo xtask ktest qemu -p starry-kernel --arch riscv64 --profile release --config venuos/configs/build-riscv64-qemu-heap-retain.toml`，要求链接和实际内核测试同时通过；默认 TLS 模式使用真实 ArceOS 抢占、Fair、定时器验证。最终 ELF 还需核对保存 ra 后的 AUIPC/JALR，不能仅把汇编解析或静态检查算成运行证明。同一配置现已通过真实 RV64 SMP4 的 252/252 项；RV64 默认 TLS 的抢占/Fair/定时器和 LA64 SMP4 memtest 均通过，ax-cpu 40 项 Clippy 组合通过。两个最终 ELF 均确认 AUIPC/JALR 使用已保存的 t1，保留 ra；非 TLS 测试镜像 vector 到 handler 仍相距 1,189,062 字节。修复保持为独立 fix 提交，便于上游复用。


## 41. slab 元数据临界区复用 IRQ 排斥

第三十五轮曾在 buddy-slab 原配置上试验，只让私有 `PercpuSlab::with_inner` 在实际硬件 IRQ 已关闭时使用同一 inner raw lock。外层 heap gate、buddy、remote hint、精确 Usages 与所有页释放责任不变。第三十四轮 TLSF 产物已完整冻结，避免修改其测量输入。

### 41.1 私有闭包的排斥证明

`SlabTrait` 是公开安全入口，不能假定调用者总持有 GlobalAllocator 的 heap gate。因此每次先观察真实 IRQ 状态：已关闭时才进入 raw 分支，开启时继续原 `lock_irqsave`；外部直接调用也遵守同一规则。只对 bare 内核 `target_os = none` 使用硬件观察，其他目标保持原路径；`ax-cpu` 作为 buddy-slab 的目标条件可选依赖，不创建另一套 IRQ 接口。

raw guard 仍串行化全部 CPU 对同一 slab 的修改。闭包是私有且不逃逸的同步调用，当前三个调用点只执行 SlabAllocator 的 alloc_hinted、add_slab 和 dealloc，内部仅更新页头、链表、位图与原子 remote hint。没有阻塞、IRQ 恢复、全局分配或未知回调；NeedsSlab 和 FreeSlab 返回后才由上层处理 buddy 页，所以期间不会调度、迁移或同 CPU 重入。不会借用外层可被提前 drop 的 guard，也不把 raw guard 或内部借用返回给调用方。

### 41.2 替代方案和验证边界

不实现会保留嵌套 context/IRQ 保存成本；先比较已有 TLSF；给公共 SlabTrait 新增 owner token 会扩大所有调用者契约，故采用有界私有临界区与实际状态观察。没有新锁、状态登记、ABI 或持久内容；收益不足时同时撤回私有 helper、依赖和锁文件条目。

ax-alloc 的宿主 Clippy 和标准库测试不能覆盖 target_os=none 的新分支，需用 Starry 的 bare 目标静态检查和真实 SMP 内核/MM/堆回退测试。默认 ArceOS memtest 为 musl 内核，也不能冒充该分支的运行证明。ax-alloc 与 Starry 合计 117 项 Clippy 组合通过，完整生产构建、RV64 252 项和 LA64 256 项真实 bare 测试均通过。原始盘同核开发筛选为 840.55 s，没有超过第三十三轮的 835.98 s；约 0.5% 差异不足以支持新增 unsafe 与依赖。因此撤回私有 helper、目标条件依赖和锁文件条目，恢复原 per-CPU slab IRQ-save 路径。冻结源码 e79933c、完整日志和证明保留，不把此实验计为正向收益。


## 42. 内核代码体积对照

第三十六轮在冻结第三十五轮同一源码和 buddy-slab 配置上，仅追加 rustc 的 `-Copt-level=s`。保持相同的 inline-threshold、inlinehint-threshold、强栈保护、完整调试信息、帧指针、目标 RV64GC/lp64d、PIE、no-relax、IRQ 与用户返回指令缓存屏障，不改变官方 QEMU 参数和磁盘。

### 42.1 性能假设

离线 JIT 记录中，旧 Venuos 候选约 754 秒后出现多个代码区域重复使用，MossOS 没有同类记录；这提示翻译缓存容量可能影响后段耗时，但不是完整 flush 通知或墙钟归因。第三十五轮 ELF 的 `.text` 为 17,007,172 字节。先试编译器现有体积优化选项，避免为模拟器修改核心语义或调整官方缓存容量；相对于不实现、降低内联预算和继续手工热点改写，本方案只增加一个可撤回的独立配置。

### 42.2 验证约束

`build-riscv64-qemu-heap-size.toml` 必须通过真实 xtask 构建，核对最终命令、Image header、代码体积和保留的保护标志，再冻结完整产物执行官方编译及判分。预期可能减少翻译工作，也可能因调用或循环开销而变慢，静态体积不能作为性能通过。相同源码的第三十五轮 bare 回归正在执行；若体积候选保留，再对最终配置执行相应运行验证和原盘冷缓存配对。无收益时删除配置，不改变默认优化级别。


## 43. 体积模式的默认内联预算

第三十七轮继续使用第三十五轮同一 Rust 源码，在第三十六轮体积配置中仅移除显式 inline-threshold=1000 与 inlinehint-threshold=2000，让 rustc/LLVM 使用体积模式的默认内联政策。第三十六轮 `.text` 已缩为 11,091,458 字节，但静态缩小尚未证明编译更快。

### 43.1 有界配置对照

`build-riscv64-qemu-heap-size-default.toml` 保留相同功能、opt-level=s 和全部原保护标志。与第三十六轮相比，只改变一组互相关联的内联预算，不更改默认 target JSON、Rust 工具链或模拟器。更少内联可能降低翻译缓存压力，也可能增加跳转与查找开销，需保留两份冻结产物比较完整官方编译。

### 43.2 保留条件

构建后核对实际选项和 ELF，不把缺少调试数据或取消帧指针形成的体积变化计入收益。开发筛选保持同核顺序测量，最终保留配置再进行必要运行检查与原盘冷缓存对照；第三十七轮原始盘同核开发筛选通过但耗时 988.92 s，明显慢于第三十六轮的 832.04 s；其 `.text` 虽进一步缩到 5,417,890 字节，仍不能抵消调用开销。已删除独立默认内联配置，保留历史提交 ec237a9 和冻结记录。此项没有新增 Rust、unsafe、共享状态或用户可见语义。


## 44. 缺页计划复用条目的实测

第三十八轮应用第 34 节设计，并在第三十五轮无净收益后恢复原分配器；保持 heap-retain 的 O3/内联配置，以第三十三轮为主要开发基线。第三十六、三十七轮仍是含第三十五轮 slab 实验的冻结源码，用于其内部代码生成对照，不随本轮源码修改而改变。

### 44.1 克隆与生命周期

`PageFaultPlan` 移入 lookup_entry 已取得的 Arc<VmaEntry>，通过私有 operation() 借用其不可变 MappingOperation，避免再克隆 VmaSnapshot Arc、CowBackend 的 pages/cache_domain/file 引用及 name String。VmaEntry 没有内部可变后端替换，MappingGroup 和 MappingSource 仅含元数据，没有释放页或锁预算的 Drop。原克隆与新借用指向同一可同步的页索引、缓存域和写访问 lease；这些后端 Arc 的 strong_count 不参与 COW 策略。

批量发布先独立克隆第一项 Entry Arc，确保消费或回滚 batch 时 operation 借用仍有效；原实现以完整 operation 克隆承担同一职责。取消、PTE preimage、MM epoch、VMA 权限和 MappingId 重验不变。没有新增分配、unsafe、锁、状态镜像或公共接口，不把条目引用交给用户态或 procfs 元数据读取者。

### 44.2 验证和撤回

继续复用真实 MM stale-plan、文件缓存发布、fork/COW、堆回退和 IRQ 测试，执行 Starry bare 目标的 Clippy 矩阵。构建与测量使用同一原始盘、冻结产物和节点 1；体积候选独立记录，不把其收益归入 VMA 克隆减少。无收益或生命周期验证失败时恢复原按值计划，保留既有事务和公共能力。第 34 节此前暂存说明由本轮实际启用状态取代；Starry 112 项 Clippy 组合已通过；恢复原分配器后的真实 RV64 252 项与 LA64 256 项均通过，完整编译为 836.12 s，与第三十三轮 835.98 s 基本持平，没有独立收益；已恢复按值 operation，保留冻结源码与两架构功能证据；撤回后 112 项 Clippy 组合全部通过，五个 Rust 源文件逐字等于实验前版本。


## 45. 陷阱入口的零页松弛故障

第三十一轮松弛镜像已完成高地址跳转与内核横幅，但进入中断后停滞。独立只读诊断使用同一冻结 ELF、官方原盘和项目生成的 QEMU 命令，以 HMP 暂停观察三次寄存器；没有修改测量镜像，也不把诊断运行计为性能成绩。

### 45.1 实际故障和最小修复

三次观察都显示 CPU0 在 trap_vector_base 内递归 StorePageFault，sepc=0xffffffff80001174、scause=15、stval=0x10，tp 则是有效高地址。最终机器码在该处为 sd t0,0x10(zero)，源代码却指定 tp。LLD 23 的 [relaxHi20Lo12](https://github.com/llvm/llvm-project/blob/llvmorg-23.1.0/lld/ELF/Arch/RISCV.cpp) 对带 RELAX 标记的小绝对符号执行零页松弛；--no-relax-gp 只关闭另一种转换，不能保护此访问。

LinuxCurrent 的 tp 与 UnikernelTls 的 t0 都承载真实 CPU 局部基址。两个汇编文件增加局部 option push/norelax/pop，保护全部这类字段访问；不改变偏移、现场、调用约定、中断来源和返回屏障。原 no-relax 构建输出语义不变，已有远跳 tail 修复继续保留。

### 45.2 红绿证据边界

错误镜像的 ELF SHA256 为 f60755ff5b9590e579549b6c1625bf84360bf516a67b12ac6c00678d0bbf0fa3；原始寄存器、精确命令、机器码与符号解析位于本地 logs/mossos-20261123/diagnostic-relax31-registers。该处源代码与修复前相同，故障早于之后的 tail。修复后须在显式松弛配置下核对真实基址机器码并通过非 TLS 与 TLS IRQ 路径；静态检查或默认 no-relax 测试不能替代此证明。修复后相同配置的真实 RV64 252 项与默认 TLS 的抢占/Fair/定时器全部通过；两种最终 ELF 的真实基址均已保存反汇编与摘要证据于本地 trap-norelax-green，非 TLS 为 tp、TLS 为 t0，分别对应实际运行日志。独立冻结生产镜像已到达用户 shell，三次寄存器分别显示 supervisor timer/software/timer 中断（scause=0x8000000000000005/1/5），不再递归 StorePageFault。首次绿色诊断脚本误等未注入的 guest 命令而超时，修正为实际初始化完成事件后正常退出；失败脚本和成功证据分别保留，诊断不计性能分数。

第三十九轮以独立 `build-riscv64-qemu-heap-call-relax.toml` 重试链接松弛，沿用第三十八轮源码与 O3/内联预算。`+relax` 是当前 rustc 标记为不稳定的代码生成特征，保留工具链警告，不引入新 ISA、不修改共享 target JSON，也不关闭保护选项。先验证实际启动，再并行推进同配置内核测试与冻结原盘开发测量；只有两者均通过才保留候选，无收益则撤回配置，保留可独立复用的汇编修复。ax-cpu 40 项 Clippy 组合已通过，同配置 RV64 252 项以及 TLS 抢占/Fair/定时器均通过；完整原盘开发筛选为 846.67 s，慢于同源码第三十八轮 no-relax 的 836.12 s。没有取得独立收益，已删除松弛配置，保留默认 no-relax。冻结源码 855a0ba、三组实际运行及汇编修复证据均保留；局部 norelax 修复不依赖该实验开关，可独立复用。


## 46. 体积模式的扩大内联预算

第四十轮将在独立 `build-riscv64-qemu-heap-size-inline5000.toml` 中把第三十六轮的 inline-threshold 从 1000 提高到 5000、inlinehint-threshold 从 2000 提高到 10000。第 37 轮默认体积预算为 988.92 s，而第 36 轮保留预算为 832.04 s，说明调用与代码布局值得继续单独比较；这两项冻结数据都含后来撤回的 slab 实验，不能直接当作当前源码的独立收益。

### 46.1 成功和风险

配置保留 opt-level=s、默认 10 ms tick、buddy-slab、no-relax、全部防护与官方机器参数。更高预算可能消除带常量参数的路径分派，也可能增加翻译缓存压力和栈开销；不以静态体积或旧采样预测成绩。先冻结当前源码的完整产物，用同核原盘开发筛选，再按需要补同源码的预算 1000 对照。

### 46.2 生产验证

第四十轮已完整构建并冻结，实际 rustc 的体积、内联与全部防护选项均已核对。`.text` 增至 29,812,246 字节，构建约 13 分钟；完整原盘开发编译通过但为 840.53 s，未超过第三十三轮 O3 的 835.98 s，也没有支持继续扩大预算的证据。因此删除独立 5000/10000 配置，保留冻结源码 2ce17f4、完整输出和原 1000/2000 配置；没有把静态体积或构建成功当作性能收益。


## 47. CPU 局部 guard 的 IRQ 保存

第四十一轮仅在 `enter_irq` 和 `with_current_cpu_pin` 中复用第 32 轮已有的 save_and_disable_irqs 能力。前者原来先读再写，后者原来先读再有条件关闭；它们需要的事实都是进入临界区之前的 IRQ enable 位。RV64 的两次 CSR 操作可由一次原生保存覆盖，不改变 IRQ 来源或抢占算法。

### 47.1 所有者和恢复

`enter_irq` 把返回的 bool 交给原 RuntimeGuardState。`with_current_cpu_pin` 保持 IRQ 关闭的完整不逃逸闭包，仍只在保存值为 true 时恢复；CpuPin、状态借用和结果的生命周期不变。RuntimePreemptState、None token、硬中断分类、scheduler baton 和退出顺序沿用原实现，不引入新的共享状态或公共接口。`task_runtime::local_irq_restore(false)` 仍显式关闭中断；私有 CpuPin 闭包仍不得启用 IRQ。

### 47.2 架构成本和验证

LoongArch 不能直接套用 RV64 的成本假设。QEMU 10.0.2 的 [CRMD 定义](https://github.com/qemu/qemu/blob/v10.0.2/target/loongarch/csr.c) 设置 CSRFL_EXITTB，而 [check_csr_flags](https://github.com/qemu/qemu/blob/v10.0.2/target/loongarch/tcg/insn_trans/trans_privileged.c.inc) 只在写入时结束翻译块；只读 CRMD 可保留在当前块中。因此其私有保存函数先用带 memory clobber 的 csrrd 观察 IE：已经关闭就返回 false，不写 CRMD；开启时继续原 csrxchg，仅修改 IE 并返回交换当时的实际旧位，允许首次观察后发生 IRQ 或迁移。关闭状态下普通本地 IRQ 不能自行重新开启，新的只读分支仍保留编译器临界区边界。

私有 PLV0 读取是本轮新增的 unsafe 指令，原 mask、其他 CRMD 位和用户返回协议不变；合入前仍需领域审查。先运行 ax-cpu 与 ax-runtime 定向 Clippy，再在冻结生产产物后执行真实 RV64 抢占/Fair/定时器、LA64 嵌套抢占/定时器/SMP memtest，不能用宿主模型证明硬件 IRQ。完整原盘开发对照使用第三十三轮的 O3/内联配置，避免把第四十轮预算变化归入 guard 收益；无收益即撤回入口改动。ax-cpu 40 项与 ax-runtime 29 项 Clippy 已全部通过；真实 RV64 抢占/Fair/定时器、LA64 嵌套抢占/定时器/SMP memtest 以及双架构 IPI 已全通过。IPI 用例直接比较开启/关闭状态下远程回调前后的真实 IRQ 位及精确回调次数；完整原盘开发编译为 843.44 s，未超过第三十三轮 835.98 s；已撤回本轮两个 guard 入口及 LA 只读分支，两个源文件逐字恢复实验前版本，保留第 32 轮原生 IRQ 保存能力。恢复后的静态检查已随下一候选覆盖，不把八项功能通过当作性能收益。


## 48. 冷文件映射的有界预读设计

后续候选拟复用 CachedFile 的 Prefetch 填充通路，在只读私有文件首次缺页时为现有 fault-around 准备邻页。目前 pin_read_page_window 只让需求页启动 I/O，其余页必须已经驻留；ReadAheadState 从较小窗口增长，冷文件的首批邻页经常不能一次发布。第四十二轮已应用此设计，使用独立 build-riscv64-qemu-heap-readaround.toml；静态、标准库、真实运行与性能验证尚待完成，不预记通过。

### 48.1 政策与现有能力

[Linux v6.12 do_sync_mmap_readahead](https://github.com/torvalds/linux/blob/v6.12/mm/filemap.c) 在普通文件映射缺页上发起 read-around，并以 VM_RAND_READ 禁止常规预读；[do_read_fault](https://github.com/torvalds/linux/blob/v6.12/mm/memory.c) 的驻留页 fault-around 是另一层能力。先检索本地页缓存、MM 实现与提交历史，并于 2026-11-24 检索上游开放 PR/议题的 readahead、prefetch，没有找到等价冷缺页入口；已有后台顺序预取与同步 Prefetch 填充可复用，不新增工作队列或 folio 状态机。保持现状会继续逐步预热；重写整个缓存或物理页分配器会扩大所有权边界，先采用默认关闭的局部扩展。

源码还显示一条可重复推演的交互：ReadAheadState.plan 只按需求页更新 next_offset；例如偏移 0 的需求读入 0..3 页，fault-around 预映射其余页后，下次需求为第 4 页，却不等于状态中的第 1 页，于是被判为非连续并使用小窗口。后续需求可在单页与四页之间重复，不能把理想的逐页增长当作实际 mmap 行为。固定冷窗口避免依赖这条消费游标；它是否构成显著墙钟瓶颈仍由本轮实测判断。

MM 私有 ReadFaultWindow 在同一 VMA 快照下保存 wanted、slot 与 cold_read_ahead。新 I/O 只用于当前已经允许 fault-around 的未锁定、只读、私有、完整 4 KiB 文件页；Normal/Sequential 允许，Random 禁止。驻留邻页的既有发布仍保留。CachedFile.prefetch_mapped_read_window 把 64 位窗口约束到包含需求页的 32 页半窗口，并按文件页号及 EOF 截断；内存文件、已驻留需求页、部分 EOF 需求页和正在更新的缓存不启动该预读。

### 48.2 生命周期与失败

CowBackend 在原 cache domain 和 MM pin 已取得、但 MM 元数据锁未持有的 prepare 阶段调用预读，随后无条件执行原 pin_read_page_window。新方法使用现有 PendingFills 的 Prefetch admission；竞争或容量不足时放弃可选工作，准备失败按已有 owner 回滚、释放帧并唤醒等待者重试。可选 I/O、NoMemory 或陈旧 epoch 不直接决定需求页结果。页面只先进入同一文件缓存，PTE 权限、preimage、MappingId、MM epoch、发布取消、TLB 退休和 PageObject 生命周期仍归原事务；不新增 unsafe、后台线程、页登记表或第二套资源所有者。

新公开 FS 方法只提供有界预读，不改变既有 pin API 的驻留邻页契约；ReadFaultWindow 仅在 MM 内部使用，预计布局仍为 16 字节，不把 VMA 政策下放到 FS。竞赛实测配置留在 venuos，特征在既有接缝接线并默认关闭，无持久状态迁移；无收益时撤回方法、类型、接线和相关测试增强，不保留未使用接口。

### 48.3 功能证明和兼容边界

在既有 mapping 模块新增一项完整冷读窗口行为测试，验证冷窗口偏移与不同页内容、仅一次合并读取、EOF、失败后的需求页回退、驻留命中不读取冷邻页、部分分配失败释放帧等断言；原身份、EOF 与发布测试保持原判定，不新增字段回读测试。真实 MM 批次取消、stale-plan、fork/COW 与 exec-cache 继续验证原发布机制；保留配置还须通过实际目标上的完整编译与关键系统回归，宿主 FS 测试不能代替这些证据。两份原始 queued patch 与摘要均保留；非连续需求偏移用于确保失败回退的旧窗口确为一页，偏移 0 的旧路径默认四页，不能误判。ax-fs-ng 与 Starry 合计 124 项 Clippy 组合全部通过，包括新增特征的四架构检查；`cargo xtask test --since 160ea3e` 确认选中 ax-fs-ng 及受影响依赖，17 个包全部通过，包括完整冷窗口、一次 I/O 失败回退、部分分配释放及原缓存发布测试。真实 RV64 252 项、两种模式的 64 页可执行映射重缺页、完整 MM 转换/COW/THP 回归均通过，且两项用户回归实际启动冻结第四十二轮 ELF。完整原盘开发编译为 855.62 s，慢于同源码基线第四十一轮 843.44 s；RSS 从 2,924,474,368 增至 3,126,198,272 字节。因此 32 页冷预读不作为保留候选，下一轮先关闭此特征，再比较更小窗口与 TLB 策略，避免继续扩大无效预取。

已知基线缺口 MOSS48.1：pin_read_page_window 的既有 ReadAheadState.plan 与 prefetch_after_read 没有 VMA advice 输入，旧需求预读仍可能在 MADV_RANDOM 后加载邻页。新开关仅禁止新增的冷 read-around，不把原提示兼容性写成完整正确；最终 madvise/233 对照必须保留此部分正确结论及定位，避免把预读政策与驻留 PTE fault-around 混为一谈。高风险 MM/FS 生命周期扩展合入前仍需独立领域审查；当前仅在实验分支准备，未申请合并。


## 49. 更宽硬件 TLB 失效的对照

第四十三轮关闭无收益的 32 页冷预读，并恢复第四十一轮 guard 实验之前的实现，再以独立 build-riscv64-qemu-heap-tlb-all.toml 启用默认关闭的 TLB 动作策略。它与第四十二轮有已明确登记的组合差异，不能把全部耗时变化归为 TLB；主要开发基线仍是第三十三轮的 O3/内联配置。

### 49.1 超集动作与原退休协议

flush_tlb_requests 对多于一条范围或任一范围大于 4 KiB 的请求调用既有 flush_tlb_all_on_cpus；单页请求仍用原范围操作。全量硬件失效覆盖原请求的超集，但软件 ranges、MappingId、epoch、pending targets 与 CPU footprint 完全不改。原 live_targets 筛选、PTE 发布屏障、在线检查、同步 IPI、错误返回、ack 和隔离帧退休仍由原所有者执行，不允许以扩大动作代替未完成确认，也不修改 ASID 分配或用户返回 fence.i。没有新增 unsafe、锁、工作线程或公共函数接口。

### 49.2 成本与证据

现有 MAX_INLINE_TLB_RANGES=8 使较大批次本来就扩大到全量，RV64 本地单段阈值为 64 页。本轮针对的是较小的多段批次和 2..64 页保护、丢弃操作，尝试减少重复逐页失效和重复 IPI。没有修改共享 CPU 原生阈值，也没有合并或改写软件退休义务；更宽动作可能增加 TLB 重填开销，须保留完整负载对照。

恢复原 guard 后与本项合计检查 ax-cpu、ax-runtime 和 Starry 的受影响 Clippy 组合，保留原 MM pending、quarantine、stale-plan、fork/COW 与真实用户回归判定。若候选保留，再验证实际硬件行为与完整官方编译；无收益时仅删除该默认关闭特征、分发条件和独立配置。恢复原 guard 与本项合计 189 项 Clippy、真实 RV64 252 项内核测试、冻结生产 ELF 的两种 64 页执行映射及 MM 转换回归全部通过；完整原盘开发编译为 836.33 s，与第三十三轮 835.98 s 持平，没有独立收益。仅供第四十四轮组合对照，后续不启用，待清理本实验特征与分发分支；合入前仍需领域审查。


## 50. 缩小冷缺页预取窗口

第四十四轮把 `CachedFile::prefetch_mapped_read_window` 的可选 I/O 上限从 32 页改为包含需求页的对齐 8 页窗口，并在第四十三轮配置上启用 `venuos-mmap-readaround`。使用独立配置 `build-riscv64-qemu-heap-readaround8-tlb-all.toml`，便于与同一 TLB 策略且关闭冷预读的第四十三轮比较。第四十二轮的内存增量与耗时已证明大窗口没有收益；本轮不假定缩小后一定更快。

### 50.1 有界工作与所有权

`wanted` 仍为完整 64 位掩码，只有实际可选读取选择 8 页子窗口；MM 驻留邻页范围、VMA 政策、缓存 epoch、PendingFills 所有权、错误回退和 PTE 发布完全沿用第四十二轮。Demand 页必须仍由原 pin 决定实际结果，预取失败不吞掉 Demand 的错误。最多七个新增驻留邻页会进入原批量事务；本轮同时使用第四十三轮已单独验证的硬件 TLB 全量动作，软件退休义务不变。

### 50.2 验证与保留条件

复用同一完整冷窗口功能测试，需求页 47 的内容仍为 47，邻页由 32..63 调整为 40..46，精确验证七页、一次合并 I/O；EOF、驻留命中、一次 I/O 失败回退和部分分配释放的判定保持原样。这是窗口参数改变后的完整行为证明，不增加字段回读测试。第四十三轮已通过真实 RV64 内核测试以及冻结 ELF 的 exec-cache64 和 MM 转换回归；本轮 FS 8 项定向 Clippy、17 个受影响包标准库测试及生产构建全部通过；完整原盘开发计时为 838.64 s，RSS 峰值 3,056,353,280 字节，慢于关闭冷预取的第四十三轮 836.33 s，没有独立收益，后续不启用。无独立收益时撤回冷读 API、MM 接线、私有窗口政策与测试扩展，不保留没有使用者的能力。MADV_RANDOM 的已知基线差异继续按 MOSS48.1 记录。


## 51. Rust 堆使用量的单一原子计数

第四十五轮使用 `build-riscv64-qemu-heap-retain.toml` 的功能和编译参数，只改变 buddy-slab facade 的统计实现；对应独立配置为 build-riscv64-qemu-heap-stats.toml。前期完整采样显示 GlobalAllocator 和同步入口成本较高，而 RustHeap 每次字节分配、释放即使复用外层 IRQ 排斥，也仍取得全局统计 raw 锁。本轮只尝试消除该统计事务，不移除 heap_gate、SlabTrait 的 IRQ 锁或物理页分配锁。

### 51.1 统计所有权与一致快照

`GlobalAllocator::rust_heap_bytes` 是 RustHeap 使用量的唯一权威 AtomicUsize，原 Usages 中该位置始终为零，只有返回快照时填入原子值。字节成功分配和实际释放直接更新该计数；alloc_pages、alloc_dma32_pages 与 dealloc_pages 对公开可传入的 RustHeap 种类也必须路由到同一计数，不能假定只有字节入口使用它。其他种类继续使用同一 usages 锁。

`usages()` 持有其他种类的锁直到 RustHeap 原子读取结束；因此其他字段在该读取期间不变，返回的完整元组可在此处取快照，不能先复制并解锁再读取 RustHeap，也不把所有种类拆为相互独立的原子读取。[Rustonomicon 的 Relaxed 计数说明](https://doc.rust-lang.org/nomicon/atomics.html#relaxed) 支持只用于统计、而不发布其他内存的原子更新；分配与资源发布仍由原 heap gate、buddy、Arc 和缓存协议承担。

### 51.2 失败、验证和撤回

私有页面统计辅助函数借用仍存活的 PreemptIrqSaveGuard，把非 RustHeap raw 锁的 IRQ/抢占前置条件锚定到类型；不提供可在无排斥状态下调用的安全 raw 锁捷径。分配失败、压力回收及重试仍只在实际成功后计数，释放顺序、页缓存记账、远程 slab 发布与退出调度完全不变。没有新 worker、缓存、依赖、公共函数或持久状态。按 Rust 并发和 unsafe 规则，合入前仍需领域审查。

复用 ax-alloc 的既有有界回收和错误传播标准库测试，并在真实 RV64、LA64 SMP memtest 上验证分配、对齐、跨核释放及耗尽后的恢复；这些测试不冒充对每个统计元组的并发观察证明。ax-alloc 5 项 Clippy、19 个受影响包标准库测试及生产构建已通过，真实 RV64、LA64 SMP memtest 均通过分配、对齐、跨核释放及耗尽恢复；完整原盘开发编译正在串行队列运行，只有计时有收益才保留，否则逐字恢复 buddy_slab.rs 到本轮之前并删除专用配置，不保留第二份统计事实。


## 52. 同步入口的原生配对获取

第四十六轮在独立工作树中准备 native ax-sync 配对获取，先通过 ax-task 与 ax-runtime 36 项静态检查，再进行标准库协议验证和真实目标运行。前期完整采样把 context_enter、堆分配和 preempt exit 列为热点；既有 IRQ 保存已是原生交换，但普通同步入口仍先读取 IRQ 状态判断 preemption owner，再独立保存并关闭 IRQ。本轮复用保存返回的同一旧位，减少一次硬件状态读取，不改变锁算法。第四十五轮统计变更作为本轮基线；完整计时必须单独对比，不能把组合耗时全归于此项。

### 52.1 令牌和部分获取

`ContextOperations::preempt_irqsave_enter` 是可选的原有配对事务入口，返回同一 provider 的 ContextState。None 保留原 preempt-then-IRQ 获取，纯 preempt、纯 IRQ 和 raw 路径不变。仅 ArceOS native provider 使用 Some，host-test/test 保持旧路径；通用 ax-task 后端不解释任何 IRQ cookie。检索工作区、历史及上游开放 PR 的 ContextOperations，没有等价配对接口；选择扩展原 bridge，避免另造锁 facade 或平台后端。

native `combined_context::enter` 先取得 LocalIrqState，私有 PendingLocalIrq 在部分获取失败时恢复原状态，且不可跨线程移动。只有拥有该 0/1 表示的 runtime provider 解码旧位：旧位开启时必须建立原 preemption token；关闭时才按原 runtime owner/hardirq 条件决定是否继承 None。`enter_lock_preempt_after_irq_save` 的 unsafe 契约要求 IRQ 在整个调用期间保持关闭并使用精确旧位，普通旧入口也复用同一谓词，避免两套规则。CAS、计数、owner 指针和所有退出操作不改；仍先恢复 IRQ，再退出 preemption 并处理 pending work。没有新增 CPU 指令、锁、后台状态、资源缓存或持久迁移。

### 52.2 验证和撤回

把原两个 bridge 协议测试迁入 ax-runtime 的 sync_context_bridge 集成测试，链接既有 host-test TaskRuntime provider，并用公开接口分别执行 None 的旧事务和 Some 的配对事务，检查精确令牌传递与相同 IRQ-before-preempt 退出顺序；这是 opaque token 协议验证，不冒充真实硬件 IRQ。原 raw 事务测试保留，不增加同义用例。独立 ax-task cross-test 实测因缺少 TaskRuntime 的符号而链接失败，因此不把该次调用记为通过，也不为此引入假的运行时 provider。ax-task/ax-runtime 共 36 项定向 Clippy 已在独立工作树全部通过，迁移后重新运行的 36 项 Clippy 与 17 个受影响包标准库测试全部通过，日志明确执行 sync_context_bridge 的两个完整协议用例；独立工作树 9daf144 的生产构建正在进行，真实 RV64 抢占/Fair/timer/IPI/SMP memtest、LA64 抢占/IPI/SMP memtest 以及原盘完整编译仍待执行。前后源码和产物工作树必须分别冻结，不能把不同来源的 ELF 与映射文件混用。

不能简单把原获取顺序反转后仍读取当前已关闭的 IRQ 位，否则会错过原先开启时必须取得的抢占所有权；这里保留精确旧位作为唯一依据。若墙钟没有收益，恢复三个实现文件到本轮之前，删除新回调字段和 native 配对模块，保留现有功能证明。此项涉及运行时和 unsafe 的共享契约，仅在实验分支推进，合入上游前仍需领域审查。


## 53. 配对入口后的代码尺寸对照

第四十七轮沿用第四十六轮的 Rust 实现，仅复用 build-riscv64-qemu-heap-size.toml，把优化级别从 3 改为 s，内联阈值仍为 1000/2000。第三十六轮的小幅收益来自后来撤回过 slab raw 试验的源码，不能直接作为当前实现的证明，因此在当前统计原子与配对入口版本重新比较。

### 53.1 编译边界

保留相同目标 ISA、PIE、强栈保护、完整 DWARF、帧指针、链接 no-relax、定时参数和用户返回 fence.i。冷 read-around 与更宽 TLB 特征均关闭，分配器与所有权协议不变。这里只改变既有编译配置；不把全局更大内联预算失败的结论套用到本项，也不将小内核体积直接当成更快的证明。

### 53.2 保留条件

当前 Rust 变化已在第四十五轮通过两架构 SMP 分配回归，配对入口的标准库协议已通过；真实配对入口回归在独立工作树继续执行，并且该工作树源码在构建及测试期间保持不变。第四十七轮完整生产构建、冻结全部五件产物、官方原盘完整负载仍待执行；若最终选择该配置，再在相应冻结 ELF 上执行必要 MM/执行映射验证。源码同步只采用本地已验证实验提交，不推送或创建 PR。


## 54. 冻结符号归档的一致性

独立工作树首次冻结第四十六轮时没有 starryos.initramfs.cpio，进一步检查发现该文件只承载运行时 AXBT/AXKS 符号表。生产 build 会刷新独立 sidecar，cpio 却由 run/test 入口刷新；原 freeze 直接复制目标目录 cpio，可能把前一次运行的符号表和当前 ELF 一起归档。真实已冻结第 43/44/45/47 轮的内嵌表均与各自 sidecar 不符，因此这些旧输入不能证明当前符号归档一致性；性能脚本的成功输出和原始输入仍保留，不改写正在运行的第四十五轮。

### 54.1 从当前产物派生

`buildstorm-baseline.py::freeze` 在完整 xtask build 成功后先复制 ELF、BIN、AXBT、AXKS，再由 `pack_symbol_archive` 通过项目 `cargo xtask image pack-initramfs` 入口生成新的 symbols/kernel.axbt 和 symbols/kernel.axks 归档。没有引入第二套 cpio 打包器，也不依赖目标目录遗留的归档。`verify_symbol_archive` 解析实际 newc 内容，检查完整边界、结束标记、预期文件、重复条目及其 SHA256；`verify_kernel_files` 对带验证标记的新输入重新核验内容。

`run-frozen-buildstorm.py` 对正式 StarryOS 运行要求 symbol_archive_verified 标记，并在磁盘复制和 QEMU 启动之前拒绝旧清单。MossOS 的直接 BIN 启动不使用这些 Venuos 符号数据，保留原路径，不把参考目录内的 Venuos ELF 模板当作 MossOS 符号证据。

### 54.2 真实反例与修正

使用原第四十七轮归档调用新校验，实际因符号摘要不同而失败；正式入口对该旧清单在创建输出目录之前拒绝。把原归档完整移存 frozen47-stale-symbols-preserved，复制完全相同的四件编译产物并通过项目入口重新打包后，内容和五件产物摘要全部通过校验。等待队列尚未启动第四十七轮，后续读取修正清单；第四十六轮首个不完整冻结单独保留 INVALID-FREEZE 标记，随后从独立工作树自己的四件当前产物生成匹配归档再冻结。证据为 symbol-archive-regression.json，未放宽测试或重写已测输入。

修正只影响竞赛侧归档与正式运行门禁，Rust 源码及已通过的定向运行证明不变。最终冷盘比较只使用通过内容校验的新归档；历史 warm-host 开发数据继续按原输入留档，不能替代最终完整证据。


## 55. 当前编译配置下的 THP 对齐

第四十八轮在第四十七轮相同 Rust 实现和尺寸/内联参数上，只启用既有 venuos-thp-aligned，使用 build-riscv64-qemu-heap-size-aligned.toml。历史第二十五轮对齐实验没有使用当前内联与同步实现，不能直接作为本组合的收益证明。

### 55.1 地址选择边界

沿用 sys_mmap 中既有 prefer_thp_alignment：只处理没有用户提示的普通私有匿名映射，长度须为 2 MiB 整数倍，基本页为 4 KiB，当前 THP 模式允许；先寻找 2 MiB 对齐空洞，失败仍回到原 4 KiB 搜索。精确请求长度、显式地址、共享映射、栈保护间隙和显式禁用 THP 的政策不改。没有新增接口、所有权状态或 unsafe。

### 55.2 验证与保留

该轮只新增竞赛配置，复用先前源码的静态与 MM 行为证明；完整生产构建和匹配符号归档核验通过，原始官方磁盘开发编译为 842.25 s，相同 Rust 源码的第四十七轮为 854.11 s，仍慢于早先 O3 基线 835.98 s。与第四十七轮分别计时，选中后再在最终 ELF 上验证 MM/执行映射并进行冷盘配对，不把地址对齐本身当作性能收益。


## 56. 撤回无收益的统计和冷读实验

第四十九轮撤回第四十五轮 RustHeap 统计原子、第四十二/四十四轮冷 read-around，以及第四十三轮扩大 TLB 动作的接口、特征和专用配置。开发计时分别为 836.53 s、855.62/838.64 s、836.33 s，相对原 O3 基线约 835.98 s 没有独立收益。保留各轮原始产物和数据，不把测试通过当成保留理由，也不把清理多项的耗时差归到某一项。

### 56.1 精确恢复与保留项

ax-alloc 的 buddy_slab.rs 逐字恢复到统计原子实验之前，继续使用原词法 heap/context guard 下的统一 usage raw 锁；heap gate、slab IRQ 锁和页分配所有权从未移除。冷读相关的 FS mapping 方法和专属测试、MM prepare 窗口类型与 VMA getter、Cargo 接线逐字恢复到冷读之前；原驻留邻页、64 位掩码、EOF、取消、身份和发布测试全部保留。删除只服务已撤销公共方法的完整冷读用例，不削弱其他功能判定。aspace/mod.rs 仅恢复 TLB 动作实验之前的版本，原范围、目标、ack 和隔离帧退休协议不变。

源码对照清单保存每个文件的恢复引用与 SHA256，均为本任务的历史版本，不按整个提交反转。原生配对入口及其可执行协议回归、IRQ 保存、陷阱远跳和 norelax 修复、有界 heap prefault、缓存保留、批量发布、THP、原始符号归档修正全部保留。历史 MOSS48.1 的旧 Demand 在 MADV_RANDOM 后仍可能预读邻页的问题不由此清理修复，最终兼容表仍据实际范围说明。

### 56.2 验证与比较

默认比较使用 build-riscv64-qemu-heap-retain.toml，与第四十六轮同为 O3/内联 1000/2000、关闭新增冷读和更宽 TLB；第四十六轮合并 IRQ 入口已在自身冻结版本通过两架构共八项真实回归。清理后的 125 项 Clippy、19 个包标准库测试、完整生产构建、RV64 252 项内核测试、冻结 ELF 的执行缓存 64 页和 MM 状态转换均已通过。开发计时在第五十轮就绪后主动取消以缩短迭代，没有第四十九轮有效耗时；取消记录单独保留，不能当成内核失败。新的 freeze 会从当前 AXBT/AXKS 生成符号 cpio 并核验实际内容；正式冷盘比较留到最终候选，当前继续按开发轮快速迭代。


## 57. 同步事务的定向内联

第五十轮在第四十九轮清理后的源码上，只给 context_enter/context_exit 及 spin/rwlock 的六个完整事务函数添加 inline(always)。不再提高所有函数的内联预算，而让编译器在既有 native provider 附近看到固定操作表、上下文选择和事务临时值，尝试消除间接调用及不必要的参数传递。第四十六轮 O3 配对入口开发编译为 843.58 s，没有独立收益；本轮是对其调用边界的追加对照，若仍无收益，会连同配对候选撤回。

### 57.1 原事务和编译边界

锁字 CAS、pending context 的析构回滚、获取/释放次序、IRQ cookie、抢占 owner 和全部错误路径完全不改。RV64/LA64 原生 IRQ 保存保留编译器 memory clobber，AArch64 的 DAIF 写入与 x86 的原 IRQ primitives 仍走现有边界；不以隐藏的函数调用充当必需屏障。原强栈保护、PIE、帧指针、完整 DWARF、ISA 和用户返回 fence.i 保留。

### 57.2 验证与选择

复用已经运行的 sync_context_bridge 完整协议及实际两架构八项调度、IRQ、IPI、SMP 分配行为证明，不新增只检查 inline 属性的源码测试。受影响 ax-task/ax-runtime 的 36 项 Clippy、17 个包标准库测试、完整生产构建、当前符号归档核验均通过；两架构各抢占、IPI、SMP memtest 及冻结 ELF 的执行缓存/MM 转换共八项实际运行通过。第五十轮开发编译通过，836.20 s，相对于早先 O3 基线 835.98 s 未取得独立收益。冻结 .text 为 12,326,214 字节，第四十九轮为 17,247,302 字节。代码尺寸和耗时分别记录，不能把内联本身当成收益；若保留为最终版本，再运行对应冻结 ELF 的关键 MM/执行映射验证及正式冷盘比较。


## 58. O3 下复核匿名映射对齐

第五十一轮在第五十轮相同 Rust 实现和 O3 内联 1000/2000 参数上，仅通过 build-riscv64-qemu-heap-retain-aligned.toml 启用既有 venuos-thp-aligned。第四十八轮在尺寸优化配置下改善约 12 秒，仍需在当前基线上独立计时，不能推断不同配置之间可叠加。

### 58.1 地址选择约束

继续使用 sys_mmap 的 prefer_thp_alignment，只影响无提示、长度为 2 MiB 整数倍、允许 THP 的普通私有匿名映射。显式地址、实际长度、禁用 THP、失败回退和全部发布/失效责任不改；本轮没有 Rust 或公共接口变更。

### 58.2 测量边界

先完成生产构建，再冻结四件编译产物并从当前符号重新打包 cpio，完整校验后排在第五十轮之后进行同核原盘开发筛选。第五十轮的运行证明不代替最终所选配置的定向 MM 验证，正式冷盘对照仍留到最终候选。


## 59. COW 索引相同区间复用

第五十二轮针对完整采样中的 CowPageIndex::insert_reserved 热点，只消除失效节点同地址、同大小替换时重复的重叠查找、删除、插入与 AVL 重平衡。新的所有者区间与旧区间完全一致，已成立的不相交树不变量足以排除其他重叠，节点高度和子树无需修改。

### 59.1 所有权与失败

精确节点仍存活时返回原 BadState，reservation 已持有退休 owner 时仍返回 StaleReservation。替换后旧 Weak 保存在 reservation.retired_owner，待调用者释放索引锁后销毁；原两次 prune_one、预留存储和 prepared 节点释放规则保留。起点相同但大小不同时继续原完整重叠验证，不使用这个捷径；没有新的锁、unsafe、缓存或公共接口。

### 59.2 行为证明与筛选

增强既有 cow_page_index_retires_expired_weak_storage_outside_the_lock，验证零容量 reservation 复用失效页、末字节身份、新 live owner 拒绝以及树不变量；原扩大区间、相邻失效节点退休、stale reservation 和 1024 节点顺序回归保持。该行为在旧实现也成立，性能优化不伪造缺陷红绿；真实 axtest 入口、定向 Clippy、生产构建和原盘开发计时仍待完成，只有取得收益才保留。


## 60. 撤回同步配对与内联候选

第五十三轮按第 57 节的退出条件撤回原生 preempt/IRQ 配对入口和八处定向内联。第四十六轮为 843.58 s，第五十轮为 836.20 s，均没有超过既有 835.98 s 开发基线，不因体积缩小或功能检查通过继续保留扩展接口。

### 60.1 恢复边界

context、native sync_provider 和 guard 生产源码恢复到配对实验之前；spin/rwlock 事务恢复内联实验之前。保留此前 IRQ 保存、IRQ-off 单次 CpuPin 观察和 pending 退出冷路径等独立改动；不变更 COW 索引第五十二轮候选、THP 对齐与原有 MM 行为。

### 60.2 可执行协议证明

原 opaque callback 协议仍保留在链接真实 host-test provider 的 ax-runtime 集成测试，移除已撤回的 Some 分支，继续证明抢占进入、IRQ 保存和先恢复 IRQ 后退出抢占，以及 raw 模式不调用回调。不恢复曾因缺少 TaskRuntime 无法独立链接的 ax-task 测试位置。静态检查、标准库协议运行、生产冻结和关键实际调度证明仍按恢复后的源码执行。


## 61. 小块匿名映射的可选预填充设计

下一候选针对小块匿名映射的逐页缺页事务开销，复用现有 map_with_permissions_mode_classified 与 heap prefault 的失败分类。完整同探针采样中用户地址域约 20 万条，双方接近；Venuos 内核地址域约 9.3 万条，Moss 约 3.3 万条，分配与缺页发布是主要自身热点。该采样含探针成本，只作定位。设计在本实验分支实施前记录，后续合入仍需 MM 领域独立审查。

### 61.1 政策和替代方案

使用默认关闭特征，仅对无地址提示、普通私有匿名、可读写、不可执行、4 KiB 基本页且长度不超过 128 KiB 的新 mmap 尝试一次有界预填充。固定映射、文件/共享/设备、栈、显式锁定和已有强制 populate 继续原行为。相比不实现、逐页软件 fault loop 与新建 fault-around 发布机制，本方案复用完整映射事务，不增加新的页、反向映射或失效所有者。小映射不走原 append 快路，避免把已经发布的区间当成可整体撤销的新映射；VMA 增多的成本必须由全编译计时衡量。

Linux v6.12.116 的 [do_mmap](https://github.com/gregkh/linux/blob/v6.12.116/mm/mmap.c) 与 [__mm_populate](https://github.com/gregkh/linux/blob/v6.12.116/mm/gup.c) 提供显式预填充参照。本实验为内核的提前驻留政策，不声称是 Linux 默认按需驻留顺序；mincore/RSS 可更早观察到页驻留，精确字节范围、权限、零页内容、COW 和资源限制应保持原约定。若提前驻留造成资源或吞吐退化，则删除特征、配置和接线。

### 61.2 事务与验证

MappingPublication 只携带可选预填充意图；真正决定重试的是 AddrSpace 的已分类事务结果。仅在 Err(NoMemory) 且 mutation_gate 不需修复时，说明未发布事务已恢复 VMA/PTE/所有权前像，才用保留的 backend 重试原 lazy 请求。PublishedPendingTlb 必须原样返回，不能作为未发布失败重试；显式 MAP_POPULATE/MAP_LOCKED 不能因候选而变成可选。没有新 unsafe、后台工作或全局计数。

实现后通过既有 fail_next_commit_before_publish 真实失败注入，验证可选预填充失败后仅提交一次 lazy VMA、无 PTE/映射图残留，随后普通缺页仍给出零页；显式强制 population 失败则保持原错误。复用 MM 的 COW、取消、失效和真实系统用例，不为参数回读新增独立测试；使用 axtest 确认真正编译执行。最终所选冻结内核再跑原直接 mmap/MM 状态转换回归，并做独立开发计时。第五十四轮按此设计实施，特征为 venuos-mmap-prefault，独立配置为 build-riscv64-qemu-mmap-prefault.toml。另排除 MAP_NORESERVE；源码、静态与实际运行验证正在执行，尚无收益结论。


## 62. 预填充候选恢复普通地址选择

第五十一轮的 O3 与同步内联组合启用 THP 对齐后为 855.16 s，慢于同 Rust 源码第五十轮的 836.20 s；第四十八轮尺寸配置上的收益不能推到 O3。第五十五轮在第五十四轮相同 Rust 源码上，仅由 build-riscv64-qemu-mmap-prefault-base.toml 去掉 venuos-thp-aligned，继续原 4 KiB 地址搜索、THP always 与全部防护。完整生产冻结和开发筛选待执行，不重复与该配置无关的源码测试。

### 62.1 组合与观测

小块匿名 mmap 的预填充政策不变，大于 128 KiB 的映射仍按需处理；新配置不扩大投机驻留。短时 mmap 诊断与官方完整编译分别记录，只有后者可证明整体收益。

### 62.2 回滚

配置是独立竞赛资产，若预填充没有收益则与其特征接线同时撤回。此前冻结产物保持原始配置与摘要，不能改写为本配置。


## 63. 单区间映射快照免去重分配

第五十六轮针对 capture_mapping_graph_snapshot 的临时分配，只在多个输入区间时向现有 BTreeSet 插入键。mapping_slots_overlapping 对一个区间先取严格小于 start 的唯一前驱，再遍历 start..end，两个键集合不相交且各自唯一，所以单区间无需另一棵树去重；快照 slots 和 resident 的内容、排序与全部错误规则保持。

### 63.1 协议和分配

大部分 map、populate、unmap 事务以单个 range 抓取前后像，旧代码为这些已唯一的键逐步分配 BTreeSet 节点。新分支只省去该临时集合的插入，多区间 mremap 仍完整去重，包括不同区间同时覆盖一个大页 slot 的情况。没有新缓存、unsafe、锁、公共类型或失败回滚责任。

### 63.2 验证与收益

沿用当前匿名预填充源码与第五十五轮普通放置配置，用既有 COW、mremap、驻留计数、取消及失效回归验证完整快照协议，不新增只复述集合去重的用例。定向 Clippy 和启用新预填充特征的真实 axtest、冻结 ELF 的 MM 用例仍待执行；先用相同短时 dense/sparse mmap 诊断比较，再用完整 BuildStorm 决定是否保留。诊断的 16 KiB、128 KiB、1 MiB 都不触发 THP 对齐，能把第五十四轮与本轮的短时比较集中到快照实现。


## 64. COW 复用共用原精确查找

第五十七步调整第五十二轮同区间 owner 复用：不再于每次插入开头额外 exact_mut 一次，而在原重叠与 stale reservation 验证之后，共用原本为选择复用节点而执行的精确键查找。新节点插入不增加查找；同区间失效节点仍原位换 owner，不删除重插；不同大小仍走原路径。

### 64.1 拒绝与退休

所有活跃重叠先统一按原 BadState 拒绝，再检查已有退休 owner 的 StaleReservation，顺序与原始实现一致。匹配时区间大小不变，树的互斥区间、键和高度不变，旧 Weak 保留到 reservation 锁外销毁，原两次 prune_one 保留。

### 64.2 批次验证

不为这个行为不变的局部调整重复构建与完整计时，与下一项参数候选一同验证；使用既有相同区间退休、活跃重叠、扩大区间与 stale reservation 回归。短时诊断中的 16 KiB 和 128 KiB 仍在原预填充上限内，可与第五十六轮比较常见路径成本。当前没有独立收益结论。


## 65. 中等匿名映射的有界预填充

第五十八轮在第五十六轮单区间快照和第五十七步复用查找上，用默认关闭的 venuos-mmap-prefault-wide 把可选匿名预填充上限从 128 KiB 扩到 1 MiB。宽特征依赖原特征，原配置仍是 128 KiB；上限严格小于 2 MiB，避免把原本可由匿名 THP 缺页处理的完整大页映射改成基本页预填充。

### 65.1 实测动机与代价

同一无采样短时诊断中，128 KiB 密集访问由控制的 1815.67 ms 降到第五十四轮的 356.85 ms，Moss 为 409.46 ms；1 MiB 因未预填充仍为 1741.10 ms，Moss 为 366.29 ms。因此比较同一事务政策在中等映射上的效果，不引入另一套 fault-around 所有权。每次最多提前驻留 1 MiB；只访问首页时可能明显增加分配和 RSS，已有 128 KiB 稀疏访问由 130.94 ms 变为 357.20 ms，必须记录宽配置稀疏代价与完整编译 RSS，不能只报密集收益。

### 65.2 边界和验证

固定地址、提示地址、文件/共享/栈/设备、NORESERVE、显式 POPULATE/LOCKED、不可读写或可执行映射继续排除；分类 NoMemory 回退和已发布 TLB 结果完全不改。复用既有可选映射事务完整失败回归，扩大同一政策的数值范围不另建参数回读测试。新配置先完整冻结，再运行同一静态用户态诊断验证零页、写入和释放，并在真实 axtest 与 MM 状态转换中执行原规则。完整 BuildStorm 才决定是否保留；此轮同时包含第五十七步常见路径调整，16/128 KiB 诊断不受新上限影响，可独立观察该调整，整体耗时不归因到单项。


## 66. 较大堆增长的有界预填充

第五十九轮用默认关闭的 venuos-heap-prefault-wide，把现有可选 heap prefault 的增长上限从 256 KiB 扩至 1 MiB；原配置仍使用 256 KiB，宽特征依赖原特征。对较大增长是否有效尚无完整负载数据，本轮作为独立可撤回参数实验，不把匿名 mmap 的短时收益当成 brk 收益。

### 66.1 事务和兼容范围

resize_heap_break 的原 map_heap 闭包、映射权限、精确 break、失败分类与回滚完全不变。只有新增增长本身不超过上限才提前填充；未发布 NoMemory 且无需 repair 时仍用原 lazy 增长，已发布 TLB 未完成不重试。1 MiB 仍低于 2 MiB，保留更大增长的原按需/THP 路径。RSS 可能更早上升，必须记录峰值。历史 MOSS26.2 的 RLIMIT_DATA 缺口不由阈值实验修复，最终 brk 兼容结论仍据真实范围保留。

### 66.2 验证与保留

复用 heap_prefault_rollback_preserves_lazy_growth_and_child_contents，验证原规则的零页、父子 COW、失败后 lazy 回退和精确 break；扩大同一政策的参数范围不新增回读上限的用例。第五十六轮带 mmap 预填充的新事务用例及整组 253 项已真实通过，更宽 mmap 的冻结 ELF 正在运行执行映射/MM 用例。新堆阈值仍需自身生产冻结、定向 Clippy、关键实际运行及完整 BuildStorm 才决定是否保留；当前没有收益结论。


## 67. 带基本页尾部的匿名映射对齐

第六十轮通过默认关闭的 venuos-thp-aligned-tail，在原 THP 对齐能力上允许长度至少 2 MiB 的非整数倍匿名映射。旧配置仍只选择 2 MiB 整倍数。实际诊断中 2 MiB 加一页的密集访问在控制第五十九轮为 1646.19 ms，Moss 为 343.15 ms；这类 VMA 未对齐时，除恰好已对齐或距离下一边界仅一页的放置外，整个范围不包含可用的 2 MiB 对齐区间。

### 67.1 放置与所有权

仍只对无地址提示、普通私有匿名、4 KiB 基本页和允许 THP 的 MM 尝试现有 2 MiB 空洞搜索，精确请求长度、上界、栈保护间隙、权限和 4 KiB 搜索回退不变。新配置不扩大 VMA，不把尾页并入大页，也不强制物理大页分配；故障处理继续由现有 THP 计划、失败回退、拆分、COW、反向映射及 TLB 所有者执行。没有新 unsafe、硬件接口或页表格式。

### 67.2 验证与取舍

使用独立保存的带尾页诊断，验证 2/4/8 MiB 加一页的每页零内容、写入和精确长度 munmap；稀疏场景记录提前分配大页的代价。沿用已有放置及真实 MM 的部分大页保护、COW、丢弃、禁用 THP 回归，数值范围扩展不另建参数回读测试；最终所选源码仍须覆盖当前两架构实际路径。实际 mmap 请求探针正在采集，完整 BuildStorm 决定是否保留，不把单个诊断结果作为整体成功。


## 68. 对齐搜索跨度与实际映射长度

第六十一轮使第六十轮对齐偏好真正覆盖带尾页请求：FreeAreaSearch::new 要求 size 是 align 的倍数，因此直接以 2 MiB 加一页和 2 MiB alignment 搜索会返回 None，后续回退基本页。新调用只对搜索跨度执行 checked_align_up(length, align)，实际 start 后的映射、记账和 munmap 长度仍使用原 length。没有改变 VmaMap 的底层契约或公共接口。

### 68.1 保守搜索与回退

例如为 2 MiB 加一页请求搜索可容纳 4 MiB 的 2 MiB 对齐空洞，但最终只映射 2 MiB 加一页。搜索 padding 没有 VMA、PTE、所有者或 RSS；较大空洞不足、越界或取整溢出时，继续现有 4 KiB 搜索，因此不会把额外对齐偏好变为原本可满足请求的 NoMemory。默认 4 KiB 对齐和既有整倍数请求的搜索跨度不变。

### 68.2 实际访问验证

保留第六十轮的两种原始诊断，均未显著改善。另一个诊断先写入再检查相邻零字节，避免先读零页影响后续大页路径；第五十九轮的 2 MiB 加一页密集访问为 647.76 ms，第六十轮为 623.18 ms，尚不能作为新偏好生效证明。本轮在完整生产冻结后复跑相同输入，同一 Node 1 的 2/4/8 MiB 加尾页密集写入从第五十九轮的 634.45/303.44/135.42 ms 降到 18.84/13.86/11.05 ms；稀疏访问从 7.36/3.25/1.46 ms 升到 17.19/7.22/3.03 ms。真实 RV64 内核测试 253 项通过，固定冻结 ELF 的执行缓存 64 页和 MM 转换系统回归通过，后者包含部分保护、COW、丢弃和精确解除映射。完整 BuildStorm 尚在测量，诊断收益不构成整体成功。


## 69. 原上下文协议上的同步事务内联

第六十二轮只重新评估原 preempt-then-IRQ 协议上的八处同步事务内联，不恢复已撤回的可选配对字段和 native Some provider。第五十轮是配对获取与内联的组合，836.20 s 没有超过旧基线；它不能独立证明单纯内联的效果。本轮沿用第六十一轮 MM 与配置，单独记录这一边界。

### 69.1 编译与协议

只给 context_enter/context_exit 及 spin/rwlock 的六个完整事务标记 inline(always)，原函数体、opaque token、失败 RAII、CAS 和 IRQ-before-preempt 退出次序不变。保留所有架构 IRQ primitive 的 compiler memory clobber、强栈保护、帧指针、完整 DWARF、PIE、RV64GC 和无条件用户返回 fence.i。

### 69.2 验证与保留

使用 ax-task/ax-runtime 定向 Clippy、已有可执行 opaque 协议与实际调度/中断回归，纯属性变化不新增镜像源码的测试。该轮定向 Clippy 的 36 个检查通过，RV64/LA64 的 `task-preempt-guard` 和 `task-ipi` 四个真实 QEMU 用例通过。该轮完整冻结后再计时，没有独立收益则撤回八处属性；不把代码尺寸变化作为成功。前序 MM 参数策略的取舍另由自身完整结果决定。


## 70. 大页候选恢复较小堆预填充

第六十三轮配置保留第六十二轮原协议内联、大页尾部对齐及 1 MiB mmap 预填充，把堆预填充恢复到 256 KiB。第五十九轮独立扩大堆阈值后完整 BuildStorm 为 852.86 s，第五十八轮为 833.59 s，未观察到收益；继续扩大堆驻留缺少实测依据。该候选只变配置，不增加另一份内存实现。

### 70.1 单一变量与所有权

`build-riscv64-qemu-thp-mmap-prefault.toml` 相对第六十二轮配置仅将 `venuos-heap-prefault-wide` 改为 `venuos-heap-prefault`。`AddrSpace` 的既有堆增长事务继续决定回滚、发布和精确 break，默认较小阈值不影响 mmap 的 `ANONYMOUS_PREFAULT_LIMIT`，也不改变 `MappingPublication` 的 NoMemory 回退。

### 70.2 完整测量与边界

使用独立冻结产物，与第六十二轮沿用同一官方镜像、QEMU 及 CPU 绑核串行筛选。功能路径已经有真实堆增长回滚与 fork/COW 回归；配置数值选择不另写回读测试。该轮尚无完整编译结果，不能以第五十八轮成绩替代当前组合的证明。


## 71. 连续堆增长复用现有映射

第六十四轮针对 `resize_heap_break` 每次增长都创建新 COW 来源和 VMA 的成本，选择默认关闭的 `venuos-heap-extend` 复用已有 `extend_area` 事务。第六十一轮完整开发测量为 830.62 s，仍高于 MossOS；采样中 VMA 节点销毁、COW 索引和分配成本突出。本轮不从微基准推导完整编译收益。

### 71.1 复用边界与替代方案

不修改方案保留每段堆增长的独立来源；共享整个映射操作曾无独立收益，且不能去除 VMA 分段；合并已各自物化的来源会扩大所有权风险。本轮只扩展紧邻新后缀的单一原来源，条件是堆地址内、`[heap]` 私有匿名基本页、当前/报告/最大权限均为堆的 RWU、默认大页建议、默认 advice 和未锁定。修改过保护、建议、命名或锁定的边界继续原新映射路径，不合并两个已有来源。

### 71.2 提交、失败与驻留

把原扩展实现分出私有 `extend_area_classified`，公开既有包装仍将 `PublishedPendingTlb` 转回原错误。堆调用消费分类结果，已发布扩展同时发布精确 break；未发布失败恢复原 VMA/PTE/所有者及 break。复用扩展为 lazy 后缀，不进行可选预填充；首次或不兼容增长继续原有预填充与 NoMemory 回退。它可能减少物理驻留和创建来源，但不放松权限、越过碰撞或绕过 TLB 确认。关闭 feature 即恢复旧政策，无持久迁移。

### 71.3 验证与保留

增强已有真实堆回退与 fork/COW 用例，连续增长后检查零内容、父子隔离、精确 break、部分收缩及未发布失败后的状态。原 MM 事务用例继续覆盖 pending TLB 和回滚，定向 Clippy 和实际内核测试证明共用扩展包装不回归。生产完整冻结后以同一官方脚本计时，无收益则撤回政策。独立领域审查仍是合入上游的前置条件，当前只在实验分支迭代。


## 72. 权限未变的保护请求

第六十五轮检查同权限 `mprotect` 的重复工作。第六十四轮的连续堆回归 253 项及直接 brk 系统回归 77 项均通过；其完整计时仍在队列中。旧采样包含 `apply_protection_unpublished`、`sys_mprotect` 和 TLB 提交成本，当前 `protect_with_reported_flags` 即使权限未变也准备拆分、快照、发布和 shootdown。MossOS 自带实现说明提示了此类 fast path，语义依据独立采用 [Linux v6.12 mprotect_fixup](https://github.com/torvalds/linux/blob/v6.12/mm/mprotect.c)：`newflags == oldflags` 时不重写 PTE。

### 72.1 门禁与替代方案

默认关闭的 `venuos-mprotect-unchanged` 复用现有最大权限验证遍历，顺带证明整个非空请求无空洞且当前硬件权限与报告权限均等于请求。仅在 MM 无 NeedsRepair 且没有 pending TLB 时提前返回；待确认的旧翻译仍走原事务，不能因 VMA 已显示新权限就报告成功。系统调用入口的参数、按 VMA 的前缀提交、文件能力和 memfd seal 检查不变。

### 72.2 页面与所有权

快路径只读 MM 锁下的不可变 VMA，不修改 epoch、PTE、slot、rmap、RSS 或页所有权；已有只读 COW PTE继续触发写缺页。真实权限变化、空洞、报告权限差异、修复状态和 pending receipt 保留原保护过程。相比先展开 PTE 再判断，本方案无需页面分配或遍历；相比入口单看 PROT 参数，它保留内部状态所有者的判断和全部前置门禁。关闭 feature 恢复原流程，无持久数据迁移。

### 72.3 功能与性能证据

增强既有保护回滚用例，检查同权限请求保留 PTE 身份及 epoch、fork 后不擅自升级 COW 权限，随后真实权限变化仍触发既有确定性回滚。通过现有真实 MM 保护/COW/丢弃系统用例验证，再以完整冻结内核运行官方编译。此项尚无完整性能结果；不以省去事务次数宣称整体达标。合入上游仍需独立 MM 领域审查。


### 72.4 待确认记录的回归判定

首次原生回归在新增 pending 用例中失败，失败日志与精确 axtest ELF/BIN 保留于开发记录。测试原先要求同权限调用后全部旧 receipt 为空，超出了原保护事务的契约：本次可发布并完成新的确认，同时旧 receipt 继续独立保留所有权等待原确认。修订后的判定在注入旧 receipt 后要求调用报错或 epoch 推进，直接拒绝无事务返回；随后通过原确认接口退休合成记录。已有“无 pending 时 epoch 与 PTE 必须不变”和真实权限变化回滚断言保持完整。第二次回归证明 pending 分支已进入原事务，但后续旧用例的可写输入被该事务按既有 COW 政策降为只读；补充断言该只读状态、执行真实写故障并重新断言可写，再执行原回滚判定。两次失败日志及精确内核均保留，生产保护实现没有因此修改。此修订只改变 `#[cfg(all(test, axtest))]` 测试与说明，不改变候选生产代码；第六十五轮冻结仍锚定 `114d5ca` 的实际生产构建，实际原生测试另记修订提交。


## 73. 新 COW 区间复用重叠判断

第六十六轮从现有实际采样的 `CowPageIndex::insert_reserved` 热点减少重复树遍历。原流程已在同一 IRQ-safe 索引锁下完整确认新区间没有重叠，随后仍执行 exact 查找和第二次 first_overlap 查找。本轮保存首次 `first_overlap` 是否存在节点；没有重叠时，这两个后续查询都必然没有结果，可以直接使用已准备的节点。

### 73.1 条件与错误优先级

每个已安装区间都有非零合法长度，因此与新 start 完全同键的区间必然覆盖 start，首次无重叠就证明不存在 exact 节点。锁一直存活，验证和插入之间没有其他写者。原 live-overlap 的 BadState 检查仍最先完成，`retired_owner` 的 StaleReservation 检查仍在准备存储之前；没有 prepared 节点时仍返回 StaleReservation。存在任一重叠时继续第五十七轮的相同区间复用、扩大范围检查与退休路径，不引入新的索引或所有者。

### 73.2 资源与验证

每次插入原有两次 prune、平衡树旋转、节点分配和锁外析构不变，没有 feature、新分配、新 unsafe 或共享状态。复用既有相同区间/扩大区间、live 冲突、失效 reservation、1024 节点双向增长的原生用例；真实 MM/COW 生命周期继续通过原内核测试入口。完整编译测量使用第六十五轮配置，独立报告这次私有实现变化；尚无收益结论。


## 74. 缺页计划传递的内联边界

第六十七轮针对实际复制调用诊断中的缺页计划传递。独立冻结第六十一轮的完整官方编译诊断获得保守编译窗口内 3,173,976 个 1/64 内核 memcpy 入口采样点；系统性采样可能与周期模式重合，不能直接当精确次数或 CPU 时间。按返回地址与同一冻结 ELF 归因，`handle_page_fault_result` 的 400/560 字节复制以及 `prepare_fault_deposit` 的 400/464 字节复制突出，主要搬运计划与准备结果。诊断耗时 858.44 s 不能当性能成绩。

### 74.1 最小代码生成变更

本轮仅为 `AddrSpace::plan_page_fault`、`prepare_page_fault`、`prepare_fault_deposit`、`MmPin::handle_page_fault_with_available_memory` 和 `resolve_page_fault_plan_with` 标记 `inline(always)`，让优化器在既有调用方消去大型返回值和参数的栈中转。没有新 Box、共享 owner、unsafe、锁、返回类型或错误分支，不把计划改成另一份状态。对比不修改与共享整个 plan 的替代方案，内联不引入每次缺页的分配及引用计数；代价是可能增加代码尺寸或寄存器压力，须以完整编译实测决定保留。

### 74.2 验证与约束

沿用第六十五轮配置与第六十六轮 COW 插入实现，构建命令继续保留强栈保护、帧指针、完整 DWARF、PIE、RV64GC 及无条件用户返回 fence.i。现有真实缺页、COW、pending TLB、回滚、执行缓存与保护系统回归验证语义，纯内联不新增重复的字段或源码镜像测试。冻结完整产物后单独测量；当前没有该轮性能结果，代码尺寸变化与复制次数减少均不代替目标达标证明。


## 75. 无 flock 状态的关闭路径免全局扫描

第六十八轮从完整复制诊断定位 `release_locks_on_close` 的重复任务快照：保守编译窗口内该调用者有 337,374 个 128 字节 memcpy 样本。实际代码在每次关闭有 inode 的文件时先调用 `fd_tables_contain_file`，扫描所有未退出任务的 FD 表，然后 `release_flock_lock` 才发现该 inode 没有 flock 状态。大量普通编译输入文件也支付了全局快照、引用计数和表锁成本。这里的系统性 1/64 样本用于定位，不能当精确调用总数或耗时。

### 75.1 先核对状态，再判断最后描述符

默认关闭的 `venuos-close-flock-scan` 让关闭路径通过 crate-private `release_flock_after_last_descriptor` 延后求值现有的最后 FD 判定闭包。辅助函数先沿原 `existing_flock_state` 取得 StatePin；状态不存在时按原释放函数已有的条件返回，整个 FD 表扫描不再发生。状态存在时，保留 StatePin 身份再执行原扫描与释放体，避免在扫描期间把相同 key 的状态移除并换成另一个状态。原公共 `release_flock_lock` 保留签名和无条件释放行为，通过恒真判定复用相同实现。

### 75.2 同步、关闭与并发

判定闭包执行时既不持有 flock 索引锁，也不持有 entries 锁；StatePin 只保留生命周期，不改变原 FD 表及 entries 锁顺序。缺失状态的判断是本次清理的观察点，之后并发创建的状态继续由原文件引用和锁获取路径拥有；没有新增无锁标记、缓存或第二份状态。POSIX close-eats-locks、on_close、inotify、描述符实际 drop 及 drop 后唤醒保留原顺序。有状态的 dup/fork/共享 FD 最后关闭仍执行原全局判断，不改为猜测 Arc 强引用数。Linux 固定依据为 [v6.12 locks_remove_file/locks_remove_flock](https://github.com/torvalds/linux/blob/v6.12/fs/locks.c)，其中同样先确认 inode 锁上下文及相应锁表存在。

### 75.3 验证与回滚

复用现有 `test-dup-fcntl`、`test-fcntl-lock-lifecycle` 与 `test-flock-cloexec` 的真实系统用例，覆盖重复描述符、父子继承、阻塞唤醒、关闭、退出和 exec。必要时与相同 Linux 测试输入对照，不另加状态回读或源码镜像测试。定向 Clippy、冻结实际内核及完整官方编译决定保留；默认配置与关闭 feature 的路径沿用原扫描顺序。独立文件锁领域审查是合入上游前置，当前仅在实验分支迭代。


### 75.4 实际系统回归与对照缺口

第六十八轮 140 个定向 Clippy 检查通过；同一生产冻结 ELF 的 `test-dup-fcntl`、`test-fcntl-lock-lifecycle`、`test-flock-cloexec` 三个真实程序全部通过，沿用原按程序隔离 PID/挂载命名空间与 procfs 的 runner。相同镜像和原始程序在 Linux 6.12.116 上为 2/3：前者在创建挂载别名的准备阶段失败，第二次 `fsmount` 返回 EINVAL，而原测试只在 EBUSY 时改用 `open_tree`；另两个生命周期程序通过。原始失败输入、输出和镜像校验均保留，没有放宽判定或修改测试逻辑，跨挂载 Linux 对照因此仍是明确证据缺口。该缺口不作为性能成功证据，也不据此改变挂载系统调用实现。

## 76. 文件关闭候选恢复原堆增长策略

第六十九轮只关闭第六十四轮的可选堆扩展，保留第六十八轮其余生产代码和特征。独立完整开发结果为第六十三轮 828.44 s、第六十四轮 833.35 s，未观察到堆扩展收益，因此下一组合回到原 256 KiB 有界预填充与普通增长。

### 76.1 单一参数与已有证明

`build-riscv64-qemu-close-flock-base.toml` 相对第六十八轮配置仅删除 `venuos-heap-extend`；没有修改 Rust、公共接口或新的内存行为。原增长及可选预填充的回滚已由前序真实测试证明，文件锁机制沿用第六十八轮的三项系统回归。新产物冻结后运行直接 brk 回归，再用完整编译衡量当前组合，不能借用其他配置的成绩。

### 76.2 快速对照顺序

把第六十六轮 COW 去重及第六十七轮内联合并在 Node 0 第六十七轮基准中筛选，第六十八轮在相同 Node 0 随后运行；Node 1 在第六十五轮之后优先筛选第六十九轮。两条开发队列的 CPU 不重叠，均标记开发测量；最终同机冷缓存对照仍须停止所有自己的构建、诊断和其他虚拟机后串行执行。


## 77. 保护更新复用原 VMA 树位置

第七十轮针对完整分配诊断中的持久 VMA 树成本。第六十一轮保守编译窗口的系统性 1/64 分配入口样本中，`vma::insert_node` 为 154,094，`remove_node` 为 102,175，常见原始 Layout 参数为 8/104；样本只用于定位，不作为精确分配量或运行时间。`with_permissions` 即使修改一个完整 VMA，也先删除再插入，并为中间 body 建立一份随即丢弃的 Arc 片段。

### 77.1 保留持久快照与树形

对范围恰好等于一个已有 VMA 的请求，构造一次新 entry 并沿原搜索路径替换 payload，边界和 key 完全相同，左右子树及高度不变，因此不需要删除、重新插入或旋转。每个新路径节点仍通过原 `VmaNode::with_children` 重算 gap、len、locked_pages 和 max_mapping_id；旧根及读者保留的旧节点不修改。完成后继续原 `coalesce_compatible_near`，不取消邻接合并。非完整 VMA 范围继续原拆分流程。

### 77.2 坐标、身份与临时分配

把 `VmaEntry::fragment` 原有快照 fragment 与 `MappingOperation::fragment` 坐标变换集中为私有 components 准备，再由原 fragment 包装创建 entry。保护 body 直接调整准备出的 snapshot 权限后创建最终 entry，省去临时 Arc snapshot/entry 及第二次 operation 克隆；MappingId、VmaId、源偏移、最大权限、建议和锁定策略仍由原变换保留。没有 inplace 修改、新 unsafe、全局状态或所有权模型。

### 77.3 行为与筛选

增强已有保护 successor 用例中的完整范围变更，验证旧根、id/源偏移/最大权限和新当前/报告权限；原部分更新、合并、随机确定性模型及 MM 回滚继续执行。使用定向 Clippy、真实 253 项内核测试和固定生产 MM 回归后再进入完整官方编译筛选，不把减少节点构造本身作为性能达标。源码变更保持私有实现，合入上游仍按既有 MM 审查边界处理。

## 78. AVL 平衡直接构造最终节点

第七十一轮继续减少 VMA 分配。原 `insert_node`、`remove_node` 和 `remove_min` 都先创建一个不可变节点再交给 `rebalance`；发生单旋时这个临时节点随即丢弃，双旋还会创建另一份中间根和中间 pivot。第六十一轮分配采样的 `rotate_left` 为 19,399 个系统性 1/64 样本，说明此路径值得独立筛选，但不代表精确调用次数或墙钟比例。

### 78.1 共享旧树与最终形状

私有 `rebalance` 改为消费 entry、left 和 right 三个准备好的所有者，以原高度差和 pivot 高度差选择相同 AVL 分支。无旋转仍分配一个节点，单旋只分配最终两个节点，双旋直接分配最终三个节点；左右及中间四个子树与旧实现逐项对应。所有最终节点继续使用 `VmaNode::with_children` 重算完整聚合量。没有原位修改已有 Arc，没有新的共享状态、unsafe、公开接口或分配器政策。

### 78.2 事务与验证

旧根、旧快照和 MappingOperation 所有者继续存活至原事务发布或回滚，失败语义和 VMA 边界不变。保持旧算法不实施不会降低分配；尝试原位更新共享节点需要扩大所有权证明，因此选择在发布前直接构造最终形状。复用既有计数、区间查找、空洞搜索、持久快照、合并和 2,000 步确定性模型测试，并运行真实内核与固定 MM 系统回归；不新增只锁定旋转调用数的测试。第七十轮 140 项 Clippy 和 253 项内核回归均已通过，本轮性能与行为证据单独记录。

本轮沿用第六十九轮配置、默认 ISA、强栈保护、frame pointer、完整 DWARF、PIE 和无条件 RISC-V 用户返回 fence.i。完整官方编译决定是否保留，局部减少分配不构成达标证据；合入上游仍遵循既有 MM 独立审查边界。

## 79. 不合并区间与锁内快照的临时所有者

第七十二轮合并两项保持行为的局部消除。第七十一轮 140 项 Clippy 与真实 253 项内核回归全部通过；第六十八轮文件关闭筛选为 837.84 s，对照同节点第六十七轮 837.38 s，暂未证明该开关有收益，待第六十九轮组合补充结果后决定保留。

### 79.1 不需要合并时直接返回

`coalesce_compatible_near` 仍先沿原规则向前寻找可合并的首项；只有首项已覆盖整个更新区间，且其后没有可合并邻居时，直接返回当前持久根。此时原 `ordered` 向量必然只有一项，原合并循环也不会改变树。跨多个片段、可向前或向后合并的情况仍走原收集与合并流程，不删除任何邻接处理。

### 79.2 借用限于原不可变根

新增私有 `lookup_entry_ref` 承担原包含区间的唯一搜索；原 `lookup_entry` 继续克隆返回同一个拥有型 Arc，公开 `lookup` 仍返回拥有型 snapshot。缺页计划在原 MM 锁下借用 entry 与 snapshot，省去两对只在当前函数内存在的 Arc 增减；跨 prepare/execute/commit 的 `PageFaultPlan.operation` 仍按原方式克隆，epoch、PTE 重验、取消、回滚和缓存页所有者不变。借用生命周期由 `&self` 约束，没有裸指针或锁外借用。

此轮不引入新的运行时协议，复用第七十一轮真实持久树模型与 MM/COW 证明，在自身冻结生产内核上运行定向 MM 系统回归，并通过 Clippy 与完整官方编译筛选。按用户允许的快速迭代口径，本轮不重复 253 项内核全组；最终候选在关键点再运行。没有性能结果前不宣称收益。

## 80. 单区间写权限能力检查免临时操作列表

第七十三轮减少 `validate_mprotect_mapping_capabilities` 对单个 VMA 的临时分配。原路径先收集全部 MappingOperation 的拥有型副本，再按操作数预留文件列表；即使匿名或私有 COW 映射没有 SharedFileMappingLease，也先分配后丢弃。第六十一轮分配采样记录该函数 12,521 个系统性 1/64 样本，本轮以实际完整编译判断收益。

### 80.1 先证明覆盖，再执行原门禁

非空请求起点命中一个 VMA 且终点不超过该 entry 的末尾时，借用原 operation 执行同一个 `check_mprotect_flags`，只有确实存在共享文件能力才为一个 lease 分配列表。起点之前由查找保证，半开区间终点检查保证完整覆盖；空范围、多 VMA 或空洞继续原函数。所有能力错误、后续 memfd seal 检查、最大权限、逐片段前缀发布及 protect 事务保持。少做可选的临时分配会消除原本仅由这些分配触发的 NoMemory，其他原始错误继续传播。没有新的所有权、锁、unsafe 或公开接口。

### 80.2 相同输入的真实证明

复用未修改的 `test-mprotect-maywrite` 和 `test-memfd-write-busy`，通过原 system/CMake 工程和每程序独立命名空间 runner 构建运行。冻结第七十一轮旧实现的两个程序全部通过，fixture 镜像中实际二进制逐字节校验；本轮冻结内核再执行相同镜像，覆盖私有只读文件加写/COW、执行段恢复、共享文件写能力、写密封和部分保护/解除映射。沿用定向 Clippy 和 MM 回归，在该关键点完成后进行完整官方编译。按用户快速迭代授权，不为单个临时分配变化重复内核全组。

已确认的既有差异 MOSS80.1：相同输入在 Linux 6.12.116 为 1/2。私有 COW 程序通过；memfd 程序中“已有只读 MAP_SHARED 映射时 F_SEAL_WRITE 成功”的检查失败，随后所谓 sealed mprotect 检查也失败。Starry 的 `file/memfd.rs::memfd_from_shared_writable_area` 仅按当前 WRITE 计数，与 Linux `mm/memfd.c::memfd_add_seals` 经 `mapping_deny_writable` 的写能力限制不同。该基线差异在本轮实现前已复现，当前性能改动保留原能力和计数语义，没有修改旧测试、放宽 matcher 或把其通过描述成完整 Linux 兼容；最终 fcntl/mprotect 对照须明确此限制。

## 81. 已关 IRQ 的嵌套 guard 省去重复状态写入

第七十四轮检查字节分配器内外两层 guard 的架构成本。全局 heap gate 保持原互斥，公开 SlabTrait 仍使用 IRQ 安全锁；即使嵌套进入时硬件 IRQ 已关闭，原 `enter_irq` 仍写状态寄存器关闭一次。与第四十一轮“总是交换保存 IRQ”的实验不同，本轮保留原先读状态的入口，仅对已经关闭的情况省去写入，不改变抢占获取协议。

### 81.1 关闭状态与编译器边界

原入口观察 IRQ 开启时继续原 `disable_irqs`，允许观察后发生正常中断或迁移；原观察关闭时，普通本地 IRQ 不可能在后续非逃逸路径自行开启，CPU 局部所有者仍由该排斥范围固定。省去的原语带有 compiler memory clobber，因此该分支显式执行 SeqCst `compiler_fence`，只保持原编译器临界区边界，不增加硬件内存屏障。随后仍以原 bool 调用同一个 `RuntimeGuardState::enter_irq`，嵌套计数、原始 IRQ 恢复、None token、调度决定和析构顺序完全沿用原实现。没有新的 unsafe、原子共享状态或平台接口。

### 81.2 独立筛选与关键验证

`build-riscv64-qemu-irq-nested.toml` 沿用第七十三轮其余配置，关闭没有独立收益的文件关闭开关。同节点第六十七/六十八轮为 837.38/837.84 s，Node 1 第六十五/六十九轮为 822.53/823.93 s，尚不能支持保留该开关；后两轮另有堆和局部内联差异，不把组合差值解释成单项收益。原文件锁源码先保留为未选实验，最终清理按所选产物处理。

本轮复用真实双架构 `task-preempt-guard` 与 `task-ipi`，后者明确比较 IRQ 开启/关闭调用的前后状态和远程回调次数，验证嵌套关闭路径不提前启用 IRQ；定向 ax-runtime Clippy 与正式生产冻结随后执行。纯 compiler fence 或 CSR 条数不作为性能成功依据，完整官方编译决定保留，最终时仍用串行冷缓存比较。高风险 runtime 合入前继续需要独立领域审查，当前只进行已授权实验分支迭代。

## 82. 单代码生成单元配置筛选

第七十五轮只在第七十四轮配置中增加 `-Ccodegen-units=1`，Rust 实现相同。release 原有 fat LTO 保留；该配置让每个 crate 在进入链接优化前使用一个代码生成单元，可能改变单元间优化与代码布局，也可能增加宿主构建时间。此前扩大 inline 预算、体积模式和新 ISA 实验没有支持稳定收益，本轮不重复它们，也不以 ELF 体积或理论去预测编译成绩。

### 82.1 唯一参数与保护选项

`build-riscv64-qemu-irq-cgu1.toml` 相对 `build-riscv64-qemu-irq-nested.toml` 只有代码生成单元参数不同；O3、1000/2000 内联预算、默认 ISA、强自动栈保护、frame pointer、DWARF、PIE 和无条件 RISC-V 用户返回 fence.i 全部保留。磁盘、官方 QEMU、8 核/8 GiB 和官方 guest 工具链也不变。实际宿主 rustc 参数与冻结产物必须独立核对。

### 82.2 关键行为与完整负载

第七十四轮 ax-runtime 定向 Clippy 与 RV64/LA64 的抢占 guard、IPI 四项真实用例均已结束且全部通过。本轮不增加 Rust 机制，不重复同一源码的每一层验证；生产构建完整退出后先冻结实际 ELF/BIN/CPIO/AXBT/AXKS，再在冻结内核上运行 MM 和私有/共享文件权限回归，随后按相同官方负载筛选。没有完整编译成绩前不保留收益结论，最终所选源码及参数仍需关键点验证和双架构冷缓存对比。

## 83. 扩大原有关闭文件缓存工作集

第七十六轮通过默认关闭的 `venuos-cache-retention-wide` 把登记前清理保留目标从 128 扩为 512。沿用第七十四轮 IRQ 配置与原代码生成单元设置，未叠加第七十五轮尚未取得完整结果的 CGU 参数。第三十三轮已证明原保留政策值得继续筛选，本轮仅评估较大工作集；不把先前扩大 inode 元数据缓存的失败实验当作相同机制。

### 83.1 同一登记表与回收责任

仍由 `GLOBAL_CACHED_FILES` 和原 inode index 持有唯一文件缓存身份，`register_cached_file` 调用同一个 `prune_with_candidate_observer`。512 是登记前清理停止目标：登记后可再加入一项，外部拥有或脏文件本来就可超过目标，不把它描述成硬上限。原 128 开关和未开启时的零保留策略不变，新 wide 特征单调包含原特征，无新的表、计数、后台任务、unsafe 或数据格式。

`page_cache_reclaim` 仍在压力下按原规则逐页回收干净且未映射的缓存；`prune_cached_files`、显式同步、ext4 orphan 清理和卸载继续严格零目标，持久性与最后 inode 释放不依赖扩大后的登记目标。较大的关闭缓存可能增加驻留或查找扫描成本，必须同时检查完整运行成功、RSS 与耗时，负收益即撤回配置和特征。

### 83.2 通用证明与筛选

复用已有 `registration_retention_is_bounded_and_does_not_block_pressure_or_explicit_pruning`、并发重开/写后关闭与压力回收测试；这些用例验证同一个参数化清理算法，不为新的数值再增加参数回读或常量锁定测试。本轮按关键点执行受影响 ax-fs-ng/Starry 定向 Clippy 与已有标准库证明，再冻结自身完整生产产物，通过 MM 和权限/共享文件回归后运行官方编译。保持官方镜像、QEMU、核数、内存及全部保护选项，不以文件保留数量替代性能达标。

地址空间研究另已核对官方 QEMU 10.0.2 的 `target/riscv/csr.c::legalize_xatp`：MODE/ASID/PPN 改变会执行 `tlb_flush`。现有内核已有 ASID 与同 MM 复用，因此当前不引入新的保留 ASID 状态，也没有修改这一硬件契约。

## 84. 撤回未获收益的 VMA 建树变化

第七十轮 Node 0 完整编译为 838.37 s，相比第六十八轮 837.84 s 没有独立收益；第七十一轮 Node 1 为 836.41 s，相比第六十九轮 823.93 s 明显更慢。因此第七十七轮恢复这两项变化前的 VMA fragment、完整保护更新和原 AVL 旋转构造，不继续保留仅有分配数量推测的实现。原始冻结产物、命令、输出与所有通过的行为验证保留。

### 84.1 恢复范围与保留证明

`VmaEntry::fragment`、`with_permissions` 和旋转/插入/删除助手恢复第六十九轮对应生产实现；不修改第七十二轮的借用查找、无合并单项分支或第七十三轮写能力检查。第七十轮增强的完整范围保护检查仍验证通用行为，因此保留在原测试中，与部分范围、旧根及合并断言共同执行。没有新增资源所有者、unsafe 或接口。

### 84.2 快速批次与实际证据

第七十六轮 ax-fs-ng/Starry 的 153 项定向 Clippy 全部通过，任务工具选择的 17 个受影响软件包标准库测试全部通过，包含缓存保留、并发重开和压力清理的通用证明。因为刚取得第七十一轮退化证据，不再构建或测量带旧建树变化的独立第七十六轮产物，而直接用第七十七轮源码和 512 工作集配置筛选组合。不能把该组合结果归因于单一参数。

第七十三轮功能 MM 和两个文件能力程序已通过，但其完整性能运行在未结束时主动取消，保留中止标记和原日志，没有性能结论；腾出的 Node 1 改为运行已冻结并验证的第七十五轮 CGU 配置。此轮重新运行定向 Starry Clippy 和 253 项真实内核回归，在自身生产冻结 MM 检查后再进入完整负载。最终以最佳完整组合与 MossOS 的同机冷缓存比较收敛。

### 84.3 当前组合关键点

第七十七轮 Starry 的 144 项定向 Clippy 与 253 项真实 RV64 内核测试均已结束且全部通过。缓存扩展前的第七十六轮 153 项静态检查和 17 包标准库证明仍作为同一缓存算法的证据；后续生产冻结与完整编译按各自产物记录，不能借用第七十一轮或未完成的第七十三轮性能结果。当前同节点新 MossOS 开发控制为 745.20 s，仍需最终串行冷缓存比较，尚未达标。

## 85. 恢复原 IRQ 入口并组合当前代码生成配置

第七十八轮恢复第七十四轮之前的 `enter_irq` 原始实现，保留原状态读取和关闭写入。第七十四轮 Node 0 完整编译为 864.85 s，同节点第七十轮为 838.37 s；期间还有第七十一至七十三轮变化，不能把组合差值全归因于 IRQ 分支，但没有证据支持继续保留该入口改动。第七十五轮相同 Rust 上的单代码生成单元配置为 819.30 s，是当前已完成 Node 1 开发筛选最快结果，仍未达到同期 MossOS 745.20 s。

### 85.1 撤回与组合边界

第七十八轮使用第七十七轮已撤回 VMA 建树改动的源码、512 文件工作集和 `-Ccodegen-units=1`，同时撤回条件 IRQ 写入。没有新增内存或同步协议，原 preempt/IRQ 顺序、所有者和完整恢复函数逐字恢复。这个组合只作为当前候选，不把整体收益归因于某一项；强栈保护、frame pointer、DWARF、PIE、默认 ISA 与无条件 RISC-V 用户返回 fence.i 全部保留。

### 85.2 路径诊断与验证

独立八路径诊断使用相同静态 C 程序和私有镜像，固定官方 8 核/8 GiB/QEMU，在 NUMA0 的 60–79 CPU 与完整测量错开物理核运行。第七十七轮 getpid、打开读取关闭、同权限 mprotect 快于 MossOS，普通匿名/文件映射接近；4,000 次真实权限切换为 633.81 ms 对 MossOS 214.71 ms，200 次 fork/exit 为 657.41/427.94 ms，100 次 vfork/exec 为 894.34/353.92 ms。全部八项完成且镜像校验不变；这些数值仅定位路径，不构成 BuildStorm 成绩或可加总的耗时归因。原始代码、fixture 和输出在本地 `logs/mossos-20261123/path-bench`。

先用恢复后的 ax-runtime 定向 Clippy 与双架构实际抢占/IPI 证明原协议，再冻结本轮完整产物、运行已有 MM/文件能力回归和完整官方编译。第七十七轮的 253 项内核和缓存通用证明已通过；本轮不重复同一恢复实现的内核全组。新的独占匿名页写权限或保护叶快照复用仍只是待验证的后续方向，没有在本轮实现。

## 86. 独占匿名页增加写权限的候选

第七十九轮针对独立诊断中真实权限切换较慢的路径。原私有 COW 策略在 `mprotect(+W)` 后无条件去除 PTE WRITE，独占匿名页随后也必须再次缺页；[Linux v6.12 can_change_pte_writable](https://github.com/torvalds/linux/blob/v6.12/mm/mprotect.c) 允许在匿名独占等门禁满足时直接赋予写权限。本轮选择其保守子集，默认关闭 `venuos-mprotect-exclusive`，先增强真实测试证明旧实现失败，再接入生产代码。

### 86.1 原事务内的严格子集

拟在原保护过程、原回滚 preimage 与 receipt 内，只对当前 MM 拥有一致 Present MappingSlot、物理地址/页大小/MappingId 均匹配、原 PTE 可读、来源为私有匿名、PageObject 为 Present/Anon 且由同一 MM 独占的页恢复 WRITE。复用已有写缺页的 `exclusively_mapped_by` 证明，明确排除全局零页、文件/缓存页、共享映射、LazyFree、待确认 TLB 和 NeedsRepair。最大权限、memfd 检查、同权限 no-op 与所有退出/TLB 路径不变，没有另建页所有者或绕过 COW。

当前 MM 元数据锁覆盖检查和 PTE 更新；fork 在同一锁内把子 slot/rmap 发布完成，因此独占检查后不能并发产生另一个 MM 的映射。文件缓存外部发布不适用于私有匿名来源，匿名回收和 LazyFree 也先取得同一 MM 锁。未来若增加 softdirty 或 userfaultfd 写保护，必须把对应阻挡门禁接入该候选，不能复用本次有限范围作支持声明。

### 86.2 替代方案与失败

保留旧写缺页最保守但继续重复完整缺页事务；根据 Arc strong_count 或单独 mapcount 推断独占不足以证明 rmap 所有者，因此不采用。整体改写 backend 保护接口会扩大迁移，本候选只在原 AddrSpace 事务中消费已验证 slot 和已有页面身份。新增 PTE 更新若失败，仍由原 `abort_unpublished_protection` 恢复全部 preimage、VMA、统计与大页拆分；发布待确认则继续原 receipt 接管。关闭特征恢复原保守策略，无持久迁移。

### 86.3 确定性证明

增强原保护回滚用例，先证明独占匿名 R→RW 不换帧/slot/RSS 且直接可写，再故障注入证明新增 WRITE 回滚为原只读，随后证明 LazyFree 必须继续写缺页并恢复 Present。原 fork/COW 部分增加真实权限往返仍保持父子只读共享；原零页用例增加同样往返且全局零页仍不记 RSS。原 pending/repair 及失败回滚断言完整保留。先用仅开特征但无实现的旧路径观察新独占断言失败，保存原 ELF/BIN/日志，再实现并运行同一组 253 项与系统 MM/文件回归，最后才测性能。独立 MM 领域审查仍是合入上游前置，当前仅进行实验分支验证。

### 86.4 旧实现失败与生产接入

仅启用特征和增强测试的 `9c610cf` 在真实 QEMU 中于 `cow.rs:2318` 的独占可写断言失败，xtask 外层返回 1；原始 ELF/BIN、源代码和日志已冻结到本地 `native79-red-failure`，没有把编译错误当作红色证明。随后接入 `MappingOperation::can_restore_anonymous_write` 与 `AddrSpace::grant_exclusive_anonymous_write`，保持原 PTE/VMA 保护过程，且只在原 receipt 提交前补写符合严格条件的叶。该检查不分配、不改变 slot、rmap、RSS 或 PageObject 状态；任何失败仍进入原全 preimage 回滚。

原同权限 no-op 仍先返回，旧 pending/repair 状态明确不进入补写，因此原测试的 COW 和待确认 TLB 行为不放宽。当前实现已经接入，但绿色 253 项与新配置的生产/MM/完整测量尚待执行，不能预记通过。

第七十九轮的 148 项 Clippy 通过，但完整 native 在既有 `split_exclusive_thp_write_reuses_subpage_without_copy` 中失败：该用例明确证明拆分大页保持只读，随后真实写缺页复用原子页。前面的独占普通页、零页、LazyFree 与共享回归已执行通过，不能把整套验证写成通过。失败日志及 exact ELF/BIN 已保存，79 产物不进入计时。

第八十轮进一步限制候选为原始 frame 大小恰为 4 KiB；拆分透明大页仍走原写缺页路径。这也避免一次保护多个子页时，对同一个拥有 512 个 rmap 的大页反复执行独占扫描。没有放宽原测试断言；保持第七十九轮全部新增回归，再真实执行同一完整 native。原始实现已经在同一新增普通页断言上确定性失败（先行红证明）；本轮需同时证明普通页新行为和原拆分大页行为。

## 87. 新开放匿名区间的批量驻留候选

请求诊断已观察到无权限保留地址之后 135168 字节的 RW 权限开放；请求记录没有返回值或 PID，不能据此声称确切成功数量或触页量。原 mmap 预填充要求初始 RW，无法覆盖这种常见分配过程。本候选默认关闭 `venuos-mprotect-prefault`，先在既有 optional population 内核用例内验证旧路径缺少预填充，保留原 mandatory 失败与全部既有断言。

### 87.1 单一所有者与候选边界

仅考虑完全位于同一普通私有匿名 VMA、旧 reported/current 无 R/W/X、未锁定且默认 advice、无 slot/无 swap、新 RW 非 EXEC、大小不超过 1 MiB 的区间。原保护事务必须先正常提交，之后复用 `populate_area_for_access` 的全部 PTE/slot/rmap/RSS 回滚与发布协议，不能直接新增页所有者或绕开 TLB。多 VMA 前缀、权限能力与 mandatory 失败不改变。

### 87.2 失败与替代方案

不实现则保留每页首次写缺页；在原保护提交前直接填充会超出其只保存保护叶的回滚能力，因此不采用。计划为原 population 提供 typed outcome 私有入口，保持原公开行为；仅 unpublished、完整回滚且非 NeedsRepair 的 NoMemory 可以保留已经成功的 lazy 保护结果。PublishedPendingTlb 必须保留既有 receipt 并传播其错误，其他错误不得吞掉。早期 RSS/mincore 与驻留时机是策略差异，类似已用 mmap/brk 预填充，不声称 Linux 驻留时间一致。关闭特征即可回退，无持久迁移；合入上游前仍需 MM 领域独立审查。

### 87.3 红证明与原事务复用

先行 `ae5a50a` 的真实 native 在 `cow.rs:4597` 因 `fresh anonymous protection must prefill its writable pages: NotMapped` 失败，外层退出 1，全部 exact ELF/BIN/AXBT/AXKS、源代码与日志保存在 `native81-red-failure`。运行器最后已刷新的上下文恰为另一个测试，不替代实际 panic 源码与消息。之后为 `populate_area_for_access` 抽取保持原 Result 边界行为的 classified 私有入口，PublishedPendingTlb 仍携带原错误；保护成功后仅对门禁候选执行该入口。增强同一既有测试覆盖失败保护仍原无权限、成功预填充的全部零内容，以及额外填充在未发布 NoMemory 时恢复 lazy RW/无 slot/无 RSS，再成功重试。所有原断言保留，完整绿色与性能仍待执行。

第八十轮普通页独占候选已通过 148 项 Clippy、253 项 native、生产冻结后的 MM 通用系统回归及原两项文件能力程序。独立八路径诊断全部通过，但权限切换 602.73 ms 未相对 78 的 589.41 ms 显示收益，不能据此保留；完整 BuildStorm 正在执行。第七十八轮 RV 完整开发计时 822.22 s，第七十七轮 LA 为 603.55 s，均通过官方判定，仍非最终串行冷缓存比较。

## 88. 新开放匿名区间共用保护发布

同一 immutable arena 程序的 12800 次逐页开放在 MossOS/80/81 中分别为 888.71/6192.28/2946.35 ms，33 页批量为 348.24/1759.03/316.73 ms，256 页批量为 376.99/2051.89/279.51 ms。81 已显著缩小差距，但逐页仍经过保护、population 两个完整 receipt。402806 次正式编译区间请求中 298988 次为 4 KiB RW 请求；记录不包含返回值或旧 VMA 状态，只作为进一步候选的依据。

### 88.1 原所有者与完整回滚

默认关闭 `venuos-mprotect-prefault-batch` 单调依赖原 prefill 特征，门禁完全沿用 81：单个 fresh 旧 NONE 普通私有匿名区间，无 slot、swap 或任何旧 occupied PTE，无大页拆分。先保存原 NONE 的完整 `MappingPreimage`，原权限与能力验证和 VMA 保护流程不变，再由 `apply_optional_protection_population` 复用原 backend 填充及 slot/rmap/RSS 所有者，把 materialization 的完整图 delta 写入同一个保护 receipt。

### 88.2 部分失败与替代

保留 81 的两个事务可作为独立回退配置；只用旧保护叶回滚不足以释放新增 frames，明确不采用。局部填充先保存新 RW VMA 的完整 preimage，只有其 NoMemory 已完整回滚且非 NeedsRepair 时继续提交原 lazy 保护。非 NoMemory 的填充失败或最后 mandatory commit 失败必须用原 NONE 全 mapping preimage 回滚，绝不把 mandatory 失败当作可选成功；PublishedPendingTlb 继续原分支保留已发布状态和错误。无新 unsafe、rmap、锁或所有者，关闭 batch 特征恢复 81 的独立 population receipt。合入上游前仍需独立 MM 审查。

### 88.3 必要证明

复用 81 的全部 253 项 native：原先首次 injected mandatory commit 在填充前发生，现在发生在填充后，仍必须返回 NoMemory、旧 NONE、无 slots/RSS 和原 epoch，故能检出误用保护叶回滚的实现；原完整内容、零页、LazyFree、fork、大页、pending/repair 检查保留。随后冻结本轮生产产物并执行原 MM 和两项文件能力系统程序，再用原 arena 和官方 BuildStorm 比较。当前仅实现候选，尚无绿色或性能结论。

## 89. 私有 VMA 中间根的节点复用

81 完整编译为 781.57 s，比 80 的 819.52 s 减少约 38 s，仍未达到 Moss RV 745.20 s。82 已通过 156 项 Clippy、253 项 native、MM/原文件能力程序和经 xtask 执行的同一 fresh-arena C 程序；独立 arena 单页为 2626.90 ms，仍显著慢于 Moss 的 888.71 ms。现有 `with_permissions` 连续 remove/insert/coalesce 的临时 successor 节点即使尚未共享，也反复分配路径节点，故83尝试默认关闭的 `venuos-vma-transient`。

### 89.1 共享旧根与独占中间节点

保留旧的全部 AVL 旋转和 `rebalance`，不重复第 71 轮旋转改写。`VmaNode::from_children` 是原聚合字段的单一构造源；`recompute_subtree` 复用它，避免另维护 gap/高度/计数/锁页数/MappingId 公式。私有 consuming insert/remove 接口只接入权限 successor 与邻近合并，借助安全的 `Arc::make_mut`：旧根仍引用的节点先复制，唯有当前 successor 独占的中间节点原位置重算和复用。VmaSnapshot、operation、MappingId、页所有者、MM 锁、receipt 与全部失败回滚不变。

### 89.2 替代与边界

原路径作为关闭特征的回退保留。整体换树会扩大 gap 索引与调用契约，不采用；直接修改共享节点会破坏 procfs/fault/rollback 快照，明确禁止。新方法仅消耗未发布的 map 值，不暴露可变节点或 unsafe；共享性由 Rust Arc 所有权判定，不把引用计数当作物理页 COW 独占证明。节点构造的单一公式同时供新旧路径使用；暂保持同一 `vma.rs`，以便与原 AVL 旋转、gap 聚合和不可变快照整体核对，避免顺便拆模块。合入上游前仍需 MM 领域独立审查。

### 89.3 证明与附带空路径

增强原 first-fit 通用用例，在保留旧根时消费 successor 删除全部真实 entries，再逆序插回，并比较完整 id/区间和独立穷举 first-fit；原权限、旧快照、源坐标、锁定页数、gap 和所有 253 项证明继续执行。另把 same-flags 的 pending 检查移到已证明权限相同的返回门禁，且空保护叶不再进入必为空的独占写恢复 helper；旧 pending/repair 回归不放宽。此举避免 changed/fresh 请求无意义地获取 pending 列表 IRQ 锁，不省略任何实际发布或 TLB 义务。完整计时决定是否保留，当前无通过或收益预记。

83 的首次生产构建与 Clippy 因旧 `insert_with_operation` 已只剩单元测试调用而在 dead_code 门禁失败，原日志保存为 `*-unused-helper-failure.log`。将该便捷函数限定 `cfg(test)`，没有新增 allow 或修改测试内容。正在 Secondary 运行的 native 仍是 `9cb959b`，其 test 配置下该函数本来就在，新增 cfg(test) 不改变任何被执行的代码；修正后的生产与定向 Clippy 将独立运行。

## 90. 邻近合并保留私有临时根

第八十二轮完整 RV 为 769.50 s，LA 为 571.45 s；同机 Moss RV/LA 开发对照分别为 745.20/667.54 s。RV 仍差约 24 s，不能声明整体达标。83 已通过 160 项 Clippy 和 253 项 native，正在生产 MM/文件/arena 与完整计时。84 继续减少同一权限事务中与实际页面内容无关的临时分配，不改变页或 TLB 所有权。

### 90.1 消耗邻近合并的输入

`coalesce_compatible_near` 的全部调用方都交入尚未发布的 owned successor。改为消耗该 map，收集原完整有序条目之后直接把输入移交给 consuming remove/insert；不再额外克隆根，让83机制能在第一次合并删除时就复用私有节点。新旧共享节点仍由安全 Arc 自动复制，旧 root/snapshot/operation 保持可读；原邻接、坐标、权限、锁与 advice 规则、AVL 旋转和聚合公式不变。无可合并项时直接返回原值。

### 90.2 片段构造与局部门禁

`VmaEntry::fragment_components` 集中原 snapshot 和 operation 的片段坐标检查；权限 body 在分配最终 Arc 之前修改普通 snapshot 值，省去马上丢弃的临时 VmaEntry/Arc 和 operation 克隆。第七十轮曾与完整区间替换一起尝试类似的片段拆分，组合未见收益并已撤回；本轮不恢复完整区间替换，在已改变的400K保护/预填充工作负载中重新实测这个较小组合，依旧以完整结果决定保留。另将预填充的 pending 锁检查放到全部 fresh/VMA 条件已成立之后，保留返回 true 时的同一门禁与原 MM 锁。

84 不新增配置、依赖或测试实例，复用83强化的 first-fit/旧根、全部253 native及真实MM/文件/arena输入；关闭transient特征仍保留原AVL路径复制。合入上游前继续独立MM审查。当前仅实现，尚无验证或性能结论。

## 91. 新开放空区间复用 fresh-PTE 发布

84 已通过160项Clippy与253项native，生产冻结后系统验证正在完成，尚无该轮计时。进一步检查发现：fresh NONE→RW 区间没有旧PTE，却仍准备普通active-target保护receipt；已有 mmap/首次缺页则使用带 `NoPendingTlbOverlap` 前置条件的新映射协议。85 默认关闭 `venuos-mprotect-fresh-pte` 并依赖 batch，先增强原可选填充用例，让旧路径在非零合成CPU footprint下暴露不必要的远程目标，再接入同一既有协议。

### 91.1 Linux 与本地刷新

[Linux v6.12 mprotect.c](https://github.com/torvalds/linux/blob/v6.12/mm/mprotect.c) 的空PTE/上级页表项跳过实际权限修改；[RISC-V update_mmu_cache_range](https://github.com/torvalds/linux/blob/v6.12/arch/riscv/include/asm/pgtable.h) 仍要求新PTE写入后的本地SFENCE。本候选不跳过本地刷新：当前 `CowBackend::alloc_new_at_sized` 调用 `PageTable::map_page`，其原 `MapConfig.flush = true` 保持不变；RISC-V用户返回 fence.i、地址空间tag/epoch和全部平台代码也不变。不支持 userfaultfd/softdirty 的当前范围不作相应能力声明。

### 91.2 无旧所有者的证明与失败

只在原 fresh prefill 全部门禁成立、完整 `ProtectionLeafPreimage` 为空且 splits 为空时，计划复用 `prepare_fresh_pte_mutation_range`；其原 gate 在 apply 前及 commit 时检查旧pending重叠，不能把 pending_count 的一次快照当作发布证明。原MM锁阻止新的mapping发布，原slot/rmap/RSS和VMA仍共用batch receipt。已有驻留PTE、PROT_NONE保留叶、swap、共享/文件/零页/COW、大页拆分、旧pending或NeedsRepair继续原协议；不清空CPU footprint或省略远程失效确认。发生未发布失败仍使用原完整mapping preimage并执行必要的同步回滚失效；PublishedPendingTlb继续保留所有者并传播。

### 91.3 先行协议证明

原可选填充用例中先保持 mandatory NoMemory 的NONE/空slot/epoch断言，再在从未安装的root上设置CPU0合成footprint，要求fresh成功receipt目标为0、完整范围保留、footprint仍为1；随后真实resident R和RW保护都必须保留目标1，确认完成后才清除合成footprint并重置。现有fresh映射pending重叠门禁与保护pending/repair回归完整保留。先观察旧实现目标1的确定性失败，再接入生产；没有把省去IPI本身当作性能收益，之后仍需真实MM/arena和完整BuildStorm。原独立MM领域审查仍是合入上游前置，当前仅实验分支。

第84轮同一immutable arena三项为2619.39/333.70/281.52 ms，相比83的2352.83/298.78/284.65 ms未显示收益，因此停止尚未启动的84完整计时队列，保留明确未测标记，不制造完整成绩。先撤回fragment_components及权限body tuple改写，恢复83的相同片段构造；保留较小的consuming合并输入和延后pending门禁供下一批继续测量。85先行测试仍在原df71116上运行，尚无生产fresh-PTE接入。下一批是组合候选，不能将其收益单独归因于TLB或VMA。

### 91.4 先行失败与生产接入

`df71116` 的 native 在 fresh保护目标断言处真实失败（旧目标1，要求0），外层退出1，exact ELF/BIN/AXBT/AXKS、源码与日志在 `native85-red-failure` 保存后才修改生产。接入仅在原保护 preimage已证为空且原fresh门禁/splits门禁满足后，替换为已有 `prepare_fresh_pte_mutation_range`，调用原 `validate_publish_preconditions` 再apply，commit仍重复原门禁。没有新刷新实现、unsafe或footprint修改，原local map_page失效和失败完整同步回滚均保留。

第83轮RV完整758.52 s，距Moss开发对照745.20 s仍差约13 s；第84轮完整未测，其tuple构造已按局部反向证据撤回。当前85为fresh发布与更小VMA合并所有权组合，所有绿色、MM/arena与完整计时仍待实际执行，不能预记通过或达标。


## 92. 单 VMA 保护的临时分配

85 的严格串行冷缓存 RV 对比为 MossOS 746.75 s、Venuos 754.52 s，仍差 1.04%；两次实际 vCPU 与 emulator 物理亲和集合一致，缓存预检最后两次均为零。85 的164项Clippy、253项native、双架构生产冻结和MM及RV文件能力/arena验证均已通过，开发LA578.77 s仍不能代替正式比较。

### 92.1 借用源条目

`VmaMap::with_permissions` 用原 `lookup_entry_ref` 证明非空区间完全位于同一源entry后，直接交给私有 `with_entry_permissions`；省去重复coverage查找、affected Vec及其源Arc克隆。跨VMA仍保留原完整coverage与条目收集，二者共用原head/body/tail、保留ID、operation片段与邻接合并过程。源借用始终锚定旧不可变root，修改只发生在未发布successor，失败销毁successor不影响旧快照。

### 92.2 最终权限片段

`VmaEntry::fragment_with_permissions` 在原snapshot/operation边界验证之后，先设置普通snapshot的最终权限，再返回最终薄Arc。原fragment委托并传原权限；省去权限body马上丢弃的临时entry及snapshot Arc。与84撤回的较大components tuple不同，这次helper返回原本就需要的Arc。没有新增unsafe、锁、页所有者、公开接口或特征；TLB、回滚、最大权限、source offset、advice与锁定字段保持。复用253项native及生产MM/文件/arena证明，不增加重复实例；计时失败即撤回，不预记收益。合入上游前仍需独立MM审查。


## 93. 单源保护的操作列表

86 通过164项Clippy、253项native、双架构真实生产/冻结/MM，以及RV原文件能力两项与arena三项。初次编排在cap真实2/2通过后误用MM成功标记而中止，修正编排检查后仅继续未执行的arena，失败日志保留，测例与判定不改。独立同一arena为1857.11/283.98/280.47 ms。严格RV正式配对为MossOS763.84 s、Venuos760.53 s，所有官方判定、连续两次零缓存与实际物理集合一致检查通过；领先0.43%，尚无正式LA与重复样本，不作最终达标结论。

### 93.1 单个拥有型操作

`AddrSpace::apply_protection_unpublished` 仍先准备原VMA successor。随后对非空且完整位于同一旧entry的范围，复制原 `operation_clone` 的拥有型operation，执行原 `validate_protect_range`、`protect_range`，全部成功才发布successor；避免 `mapping_operation_fragments` 的临时Vec和计数/收集两次遍历。跨VMA和空范围保留原列表与先完整验证后apply的次序。持有原MM锁，backend调用前不保留树entry借用；页、frame、snapshot、rollback与receipt不变。

### 93.2 失败与证明

不实现则保留每次单entry保护的无必要集合分配；直接借用entry跨backend虽可表达，却扩大树借用边界，因此继续使用原拥有型operation。无unsafe、依赖、公开接口或新特征，保持同一保护事务的不变量；复用253 native、164静态组合和生产MM/文件/arena，不新增低价值实例。源码可单独撤回，无状态迁移。完整计时未完成前不记收益，合入上游前仍需独立MM领域审查。


## 94. 单源保护持有稳定条目

87 已通过164项Clippy、253 native、双架构真实生产冻结/MM及RV文件2项和arena3项，但同一独立arena为2146.50/326.11/322.15 ms，较86的1857.11/283.98/280.47 ms退化。未启动87完整计时，保存明确未测标记。`MappingOperation` 按值包含私有dispatch enum及backend，87临时 `Option<MappingOperation>` 可能增加复制成本；这是待验证解释，不把局部时间当作准确因果证据。

### 94.1 稳定条目所有权

单源路径改用原 `lookup_entry` 返回拥有型 `Arc<VmaEntry>`，临时结果为薄指针。`entry.operation()` 的引用始终由该不可变拥有型entry保活，backend调用期间没有持久树节点的借用，也不借用 `self.vma_root`；原MM锁、最大权限、完整successor、validate/protect及最终发布顺序保持。不同于借用旧树跨backend，这里独立持有原entry的Arc；没有新增共享可变状态、unsafe或锁，entry及其中的operation在返回或错误时正常析构。

### 94.2 验证与回退

原多源列表继续保持全部验证后apply的协议，空范围也不进入单源路径。复用现有253 native、164静态组合和原生产系统程序；先用同一immutable arena淘汰退化，再做正式串行冷缓存比较。关闭改动可回退86原列表路径，无数据迁移；当前没有性能或绿色结论，独立MM审查仍为合入上游前置。


## 95. 选择原操作列表并开始最终复测

88 同样通过164项Clippy、253 native、双架构真实生产与新鲜全部产物/MM、RV原文件两项和arena三项。开发独立arena为1908.17/288.10/285.03 ms，没有证明优于86。等待全部构建/测试结束后，在相同物理核和同一不可变输入上相邻运行86、88，三项分别为1855.43/286.46/281.23 ms与1921.47/284.58/284.02 ms，均3/3且镜像不变。局部仍未显示收益，故不启动88完整计时，不宣称它在完整负载上更慢。

### 95.1 精确恢复选定源码

仅恢复 `aspace/mod.rs` 的原操作列表，撤回第93、94节快路；第92节VMA单源/最终薄Arc片段构造继续保留。除本文件和UPSTREAM实验记录之外，完整源码、构建配置及锁文件与 `7aa5a17` 精确相同。复用已从该源码真实构建并冻结的86 RV/LA产物，不重新标记旧产物来源；已有164/253与双架构系统证明适用于该相同实现。

### 95.2 最终配对边界

已完成86 RV首对为Moss763.84 s、Venuos760.53 s，领先0.43%而尚未完成最终验收。后续先补两对RV（先Venuos后Moss，再先Moss后Venuos），合并三对的各自中位数；RV达标后再完成一对LA。所有运行串行、同架构实际物理CPU集合一致、每次独立官方根盘副本并连续两次mincore零页缓存；不运行构建、其他VM或性能探针。LA尚无正式结果，不能预记完成。


## 96. 已证明空匿名范围仅更新保护元数据

86 的正式配对继续得到Venuos763.18 s与Moss746.43 s；第三次Moss745.41 s。Moss三个完整样本763.84/746.43/745.41的中位数746.43 s，而Venuos已完成760.53/763.18，即使第三次更快，其中位数也不可能低于760.53 s，至少落后1.89%。因此以明确数学界限淘汰86，停止已启动但尚无完整结果的最后一次Venuos，保存中断日志和 `CANCELLED-BY-MEDIAN-BOUND.json`，确认VM已清理；不把中断当作内核错误或完整第三样本。LA正式配对尚未开始。

### 96.1 原证明与空操作

严格 fresh-PTE 门禁已经证明普通私有4KiB匿名单VMA、旧NONE/新RW非EXEC、默认advice且未锁定、范围不超过1MiB，本MM无slots/swap，完整保护叶preimage为空且splits为空；原NoPendingTlbOverlap在apply前及commit时验证。原MM锁禁止在两次验证间出现另一名MM写入者。`CowBackend::on_protect` 是实际空函数，`validate_protect` 与 `protect_range` 只是再次通过 `occupied_leaf_ranges` 扫描该已证明空的页表范围；对齐、非空和边界也已由原 `validate_region` 证明。

### 96.2 原VMA和全部所有者协议

89 将已有门禁结果命名为局部 `fresh_anonymous`，在该分支用私有 `apply_fresh_anonymous_protection_unpublished` 执行原 `VmaMap::with_permissions` 和原root替换，省去必为空的operation列表、重复VMA遍历、backend验证及PTE保护遍历。没有改变VMA片段构造、最大权限、文件能力或错误前缀；文件/共享/linear/已有PTE（包括驻留NONE）、swap、零页/COW、THP拆分、pending和repair继续原路径。新helper只能在现有严格门禁之后调用，不作为公共空保护能力。

原fresh receipt、完整NONE MappingPreimage、局部RW population preimage、图快照/delta、frame/slot/rmap/RSS和mandatory失败回滚全部原样保留；不跳过填充的新PTE本地flush、远程确认、CPU footprint或用户返回指令同步。原 backend 没有要保护的叶，因此省去其空循环不减少任何实际PTE写入或失效义务。无新unsafe、锁、依赖、接口或特征；现有fresh特征默认关闭，LA选定配置不启用。回退只需恢复原调用，无状态迁移。新的MM实验合入上游前仍需独立领域审查。

### 96.3 复用行为证明

继续复用253 native：fresh目标0且CPU footprint仍1、普通resident保护目标1、旧NONE/无slot/epoch的mandatory NoMemory回滚，以及zero/LazyFree/fork/THP/pending/repair全部原断言。性能重构不新增复制实现的计数测试；生产冻结后执行原双架构MM及RV文件两项/arena三项，再按正式同核冷缓存比较。当前只是候选，不预记通过或收益。


## 97. 前台锁回归的合法自旋状态

89 已通过164项Clippy、双架构真实生产/全部冻结产物/MM及RV文件能力两项、arena三项，独立arena为1826.66/288.40/287.27 ms。但native是252通过、1失败，失败在既有TTY前台锁测试的“读取者从未Blocked”；全部MM断言通过。同一源码、同一编译产物再次执行仍为该失败，原日志和精确ELF/BIN/AXBT/AXKS/源码已先保存在`native89-tty-failure`，未把重跑当作绿色。

### 97.1 错误的测试前置条件

`PiMutex::wait_for_handoff` 在owner仍on-CPU、当前waiter仍最紧急且没有重调度请求时允许 `spin_on_owner`。原用例持组锁并循环yield；yield可立即再次选择同一owner，合法自旋不保证读取者进入Blocked，故“争用必定park”的测试前提不成立。TTY生产实现与89的fresh空保护没有这条调用关系，不能通过改动生产mutex或放宽原Blocked断言处理该失败。

### 97.2 强制睡眠的原行为证明

用原用例内一个有界观察任务监测读取者状态，持锁者在仍持组锁时join观察者。join使owner真正离开CPU，读取者不能继续对运行中owner自旋而必须进入原sleeping锁等待；观察者仅在确认Blocked或原两秒deadline到期后返回。持锁者随后打开组锁并保留原Blocked、join成功、前台身份、实际组锁访问和IRQ开启全部断言；不增加重复测试、任意sleep或无限重试。该文件仅在test+axtest编译，不改变生产TTY或PI实现，已登记独立接缝；绿色仍待实际运行。


## 98. 先合并左邻再插入保护片段

90 的原TTY用例经真实owner停放后，与全部253 native一并通过；164项Clippy、双架构生产/全部冻结产物/MM、RV文件两项和arena三项也通过。生产MM与89相同，独立arena为1826.79/286.84/283.31 ms，较86的相邻对照1855.43/286.46/281.23 ms未显著缩小总体差距。89和90均未进行完整计时，不从局部成绩推定完整得分。

### 98.1 原合并规则与临时树节点

`with_entry_permissions` 先插入新body，再由 `coalesce_compatible_near` 发现其左邻兼容、移除两项并插入合并项。逐页开放连续匿名区间反复经历这条临时插入/删除。91只在同一私有successor内，使用原 `can_merge_with` 找到紧邻且完全兼容的左项后，先移除该左项，以原 `merge_through` 和左项operation直接插入合并结果，省去body临时树entry的插入与删除；body本身仍由86同一薄Arc片段helper准备，不恢复大tuple临时返回。

### 98.2 身份与回滚边界

保持原body/head/tail的生成与VmaId取得次序；merge_through保留左项id、group、source_offset及全部权限/advice/锁字段，不申请新id。普通coalescer仍处理更长左链和所有右邻，最终树与原完整合并使用同一谓词、构造与左operation。只消耗未发布map，移除时仍核对原entry id；所有原AVL旋转与聚合公式不变，共享旧root和snapshot保持不可变。无新unsafe、状态所有者、依赖、公开接口或特征，现有immutable/consuming后端都沿原方法执行。

### 98.3 证明与选择

复用已增强的VMA权限、旧根、完整id/区间、逆序插回和独立穷举first-fit，以及253 native的其他权限/COW/THP/pending/rollback证明。随后冻结实际生产并运行原MM/文件/arena，以同一局部输入淘汰退化后再做正式完整比较。原列表、原coalescer和原backend事务可直接回退，没有状态迁移；合入上游前仍需独立MM审查。当前只实现候选，不预记绿色或收益。


## 99. 合并片段直接构造最终Arc

91 通过164项Clippy、253 native、双架构真实生产冻结/MM及RV原文件两项和arena三项，但独立arena为1961.43/329.58/326.50 ms，相比90的1826.79/286.84/283.31 ms退化，因此未启动91完整计时。先合并的实现仍构造并马上丢弃body的entry/snapshot Arc，零源偏移的新前缀也做了必不能成功的左邻查询，92进一步去除这两项工作，完整收益仍待实际测量。

### 99.1 薄返回与原验证

新私有 `VmaEntry::fragment_with_permissions_merging_left` 完整调用原snapshot.fragment和operation.fragment并设置原权限，保持验证次序。仅当原can_merge_with成立时，使用原merge_through与左operation一次分配最终entry/snapshot Arc；否则仍构造原body。仅返回薄Arc和是否合并的bool，不返回大型snapshot/operation tuple。非body的原fragment与无左候选路径继续原薄Arc helper，避免扩大所有片段的准备路径。

### 99.2 坐标与唯一所有者

body id仍在原head之后、tail之前取得。源offset为零且body从源start开始时，非空左项的受检offset加长度不可能等于零，故可省去必败查找；其余情况沿原lookup。caller只有在helper明确返回合并时才按原左start移除并核对id，随后插入最终Arc，普通最终coalescer不变。未发布body从未进入可见root，去掉临时Arc不省略任何发布或页所有者；原source/previous root仍持有实际operation/lease，原operation片段验证即使合并也完整执行。

### 99.3 保持范围与证明

保留全部VMA身份/源坐标/权限/advice/锁字段、原AVL与聚合构造及旧快照；89的完整PTE/slot/rollback/TLB协议不改，无新unsafe、依赖、公开接口或特征。复用253 native的完整VMA/first-fit/旧根与MM事务及固定生产系统回归，再做同输入局部与正式完整对比；未测结果不预记绿色或收益。可直接恢复90片段实现，无状态迁移，独立MM审查仍为合入上游前置。

## 100. 复用实际页所有者发布增量

92 已通过164项Clippy、253 native、双架构真实生产冻结/MM及RV文件能力两项和arena三项，独立arena为1613.07/285.94/291.86 ms。正式同核串行冷缓存配对却为Venuos737.78 s、MossOS731.78 s，仍慢0.82%；两侧官方判定、两次零缓存和实际CPU集合一致检查全部通过。因此不启动92的最终验收序列，继续优化，不能把737.78与更早、更慢的Moss样本拼成达标结果。

### 100.1 单所有者无需临时批次

`publish_prepared_pte_owners` 对恰好一个owner复用原故障路径的完整prepare/apply逻辑，集中为私有 `publish_single_prepared_pte_owner`；一个key不存在批内重复，省去publications与seen两个Vec，原多owner先全部准备、排序查重、再逐项发布的次序保持。旧硬件fault的None路径和Some路径语义不变，不根据原始PFN寻找所有者，不改变rmap、provider完成或frame生命周期。没有另建发布器、登记表或缓存。

### 100.2 填充事实形成保护回执

`apply_populate_area_with_publication` 保留原VMA逐段访问和backend调用，受检累计已经由实际slot发布产生的 `PteOwnerPublication`；原 `apply_populate_area` 仍返回页数。仅严格fresh保护的可选population使用完整发布结果，直接设置原receipt的mapping/resident/PTE增量，省去前后图快照及重复slot扫描。门禁已证明本MM该区间原来无slot；分段区间不重叠，因此实际新owner的增量和最终图差相同。大页仍按真实owner的页数与slot数分别记账，不用“页数等于slot数”的推测。

普通映射、fork、已有页、文件、共享、zero/LazyFree、THP与其他generic事务仍保留原协议及图差计算。原完整NONE preimage、局部RW MappingPreimage、MM锁、NoPending前置/提交检查、local flush、footprint与mandatory失败回滚保持。累计溢出沿原错误类别传播并回滚；只有完整回滚且无需repair的NoMemory可以保留原可选回退。无新unsafe、公开接口、特征或依赖，回退本段源码即可，无状态迁移；独立MM审查仍是上游合入前置。

### 100.3 现有功能证明

增强原可选填充用例，在原fresh目标0/普通resident目标1、NONE失败回滚、实际零内容与slot数量断言外，核对receipt实际attached/detached和anon/file/shmem增量及映射页数。它证明提交事实与真实图一致，不新增私有调用计数测试；原253用例及固定双架构MM、RV文件/arena输入继续执行。93尚未验证，不预记功能通过、局部收益或完整达标。

## 101. 填充复用条目所有权与精确空前像

93 已通过164项Clippy、253 native、双架构真实生产冻结/MM及RV文件两项和arena三项。独立arena为1616.28/305.19/299.70 ms，相比92未显示明确收益；官方原盘冷缓存Venuos完整编译737.41 s，与92的737.78 s基本持平。为快速迭代，受控停止刚开始的Moss重复运行，保存 `CANCELLED-FLAT-CANDIDATE.json`、候选完整结果和中断日志，确认QEMU清理后才编辑源码。93没有完整Moss配对结果，不宣称已证明达标或未达标；这是开发筛查取舍，非内核失败。

### 101.1 原拥有型条目保活后端

`apply_populate_area_with_publication` 已通过lookup_entry取得独立 `Arc<VmaEntry>`，现在在该Arc的块内生命周期中借用operation，省去额外的MappingOperation/CowBackend字段、String和Arc克隆。backend的populate及发布准备都只借用operation；原entry继续保活同一pages、cache_domain、文件和写访问lease，不借用self的树跨越可变调用。原Clone没有fork或登记副作用，本次不改变页所有者、域、标识符或回收边界。

87/88曾对单源protect引入另一种持有方式，局部没有收益且已撤回；这里使用populate原本就已经取得的拥有型entry，不增加该Arc查询或克隆。保留原逐段范围、backend、slot发布、增量、错误与提交顺序，完整收益仍需实测。

### 101.2 空内容仍是完整前像

`capture_fresh_anonymous_mapping_preimage` 只在既有fresh_anonymous完整门禁成立后使用：无旧slot/swap、完整保护叶前像为空、无拆分，且MM锁持续持有。它构造原MappingPreimage的全部四字段，保留当前VMA根与真实vm_stat快照，并精确记录空leaves/swapped；省去已重复证明为空的PTE/slot/swap扫描，不把保护叶列表代替映射所有者前像。父级在保护前取得原NONE根，局部helper在仅VMA元数据改变后取得新RW根；两者分别满足mandatory失败与可选population失败的原回滚职责。

fresh元数据apply不改变PTE，Cow on_protect为空；独占写恢复仅在保护叶非空时运行，与此分支互斥，因此第二次构造前空内容证明仍成立。所有非fresh路径保留原完整capture及错误分类，populate之后仍由原restore、同步失效、NeedsRepair和mandatory失败传播维护资源。没有删除前像字段或引用；无新unsafe、公开接口、依赖、特征、epoch或TLB协议。

### 101.3 匿名区间的空副作用查询

fresh门禁已确认base匿名后端，`memfd_collect_metas_touching_mprotect_range` 的原shared-file记录遍历必返回空且不修改状态；直接保留空结果，最终原resync(empty)仍调用。该遍历本来在push前过滤，因此本项只声称省去查询，不声称省去必然存在的Vec分配。文件、共享、封印、普通resident保护和所有非fresh路径完整保留，MOSS80.1的既有差异不由此修复。

本轮是上述小组合，性能只按组合评价；原253 native包含完整NONE/epoch/slot的mandatory失败回滚、fresh目标0/普通resident目标1、真实零内容、slot/RSS/receipt一致性及COW/THP/pending/repair断言，不复制私有构造测试。随后验证实际生产的双架构MM及RV文件/arena，再串行同核冷缓存比较。只需恢复本轮源码即可回退，无状态迁移；独立MM领域审查继续作为上游合入前置。94尚未执行验证，不预记绿色或收益。

## 102. 选择已验证候选并补足配对

94通过164项Clippy、253 native、双架构实际生产/全部冻结产物/MM及RV文件两项和arena三项。局部逐页提交由93的1616.28降至1386.56 ms，但官方完整冷缓存742.44 s，未通过预先设定735 s开发筛查门槛；运行器退出3，未启动Moss，不能当成已完成配对。此前93为737.41 s、92为737.78 s，近似持平，新增通用发布返回和借用未取得完整收益。

### 102.1 恢复选定生产源码

撤回93、94在 `aspace/mod.rs` 的全部试验，逐字恢复b03b67f的生产文件；保留cow.rs原可选填充用例新增的六条receipt映射/驻留增量断言，不放宽任何已有功能判定。这六行全部位于test+axtest条件函数内。除本文件、UPSTREAM记录和这些仅测试断言外，完整源码、配置及锁文件与b03b67f相同。选择现有92冻结产物，其真实构建来源仍为b03b67f，不重新标记为本次恢复提交的产物。

### 102.2 计时不确定性

92首个严格配对为Venuos737.78 s、Moss731.78 s，尚未达标；较早Moss完整样本也有745至746 s及763.84 s，单次差值不足以区分该量级的改动与宿主波动。本轮先对同一选定产物补足两对RV，以三个全部完整样本的各自中位数判定，并完成一对LA。现有首对包括不利的731.78 s对照，全量保留；不把其他源码样本混入，不把未完成Moss当成绩。

### 102.3 行为与来源

恢复后重新执行受影响Clippy和带六条断言的真实253 native；92同一生产源码已有双架构实际生产、全部产物/符号CPIO核验、MM及RV文件/arena证明可复用。生产与测试来源分别登记，正式计时仍需串行同核、每次独立官方根盘且连续两次零缓存、无其他构建/VM/profiling。若三对中位数仍未达标，再继续实现；此处只选择候选，未宣称性能目标完成。

## 103. 最终 BuildStorm 验收

选定92生产源码 `b03b67f1b25c04e35dddbe0e885f4035bfaa9c26`，完整正式数据与来源已保存到 `results/buildstorm-20261124.json`，原始串口、缓存、亲和性与官方判定保留在本地logs。本文早先的未测/未达标描述属于各历史候选的当时状态。

### 103.1 选定结果

同一源码的真实生产构建与全部冻结资产分别覆盖RV64和LA64。各完整样本及先后顺序见验收报告，选定源码通过253 native、164 Clippy、双架构MM及RV文件两项和arena三项。

| 架构 | 完整样本数 V/M | Venuos/s | MossOS/s | 耗时减少 |
| --- | --- | --- | --- | --- |
| RV64 | V2 / M3 | 739.61 | 750.87 | 1.50% |
| LA64 | V1 / M1 | 567.30 | 676.60 | 16.15% |

RV实际Venuos两次/Moss三次；任意第三Venuos有效耗时都使三次中位数不高于 741.44 s，仍不超过参考中位数。第三候选因此受控取消且未计样本，上界证明和全部实测值见验收报告。

### 103.2 适用边界

计分期间串行同物理核心、官方QEMU和未修改的官方工作负载；每次独立根盘副本且连续两次零缓存，所有前后摘要通过。按用户授权在关键点验证，样本数量如实列出；profiling与计时分开，未完成样本及其他源码不混入统计。宿主内存仍用默认NUMA政策，Venuos保留强栈保护、DWARF、frame pointer、PIE和用户返回fence.i。

Linux逐入口证据及MOSS26.2、MOSS48.1、MOSS80.1和封印保护errno差异在验收报告保留；CAgent后续处理。MM独立领域审查仍是上游合入前置，当前只交付实验分支与实际验证结果。
