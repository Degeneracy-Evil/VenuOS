# MossOS 性能对照与快速迭代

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

## 11. 可选公平调度服务请求

`TaskSystemConfig::new()` 的规范化公平请求为 700000 ns，并按最多八个 CPU 的对数因子缩放；
竞赛双架构当前均为 2.8 ms。MossOS 默认 100 Hz tick 和较长 RR 量子。
更频繁的抢占、MM 切换和返回同步可能放大 TCG 转换缓存的成本；这是待测假设，
内核样本占比不能直接证明全部宿主耗时的来源。Linux 也允许调整此吞吐/延迟取舍，
固定依据为 [v6.12.116 fair.c 的 sysctl_sched_base_slice](https://github.com/gregkh/linux/blob/v6.12.116/kernel/sched/fair.c)。

### 11.1 配置与所有权

第九轮增加 `TaskSystemConfig::with_fair_slice_ns()`，由 TaskSystem 构造边界拒绝零与
超出有限单调时钟域的取值。ax-runtime 的 build.rs 读取可选
`AX_SCHEDULER_FAIR_SLICE_NS`，生成 Option 常量，bootstrap 消费它；未设置时保留现有按 CPU 缩放的默认值。
不新增调度器、全局运行时可变状态或每任务策略镜像；既有 TaskSystem 配置仍是唯一策略所有者。

首个候选为绝对 20000000 ns，只调整 Fair 请求，周期 tick 继续 10 ms。
RR、Deadline、RT、nice 权重、yield、唤醒和跨核通知路径不变。
代价是某些公平任务的抢占和尾延迟可能增长，必须同时检查唤醒进展；不声称这是适合全部负载的新默认。
替代方案是继续默认 2.8 ms、改用已有较长周期 tick 或替换调度算法。
前者作为冻结第八轮基线，改 tick 会同时影响负载均衡回退，替换算法风险更高，先只调一个请求参数。

### 11.2 验证与回退

新接口无现有调用方需要迁移，默认构建保持原行为。配置拒绝验证在现有真实公平唤醒用例中调用 TaskSystem 构造边界，
实际 xtask 构建分别证明非法环境拒绝和 20 ms 可用；按受影响包运行 Clippy 与标准库测试。
真实调度回归复用 ArceOS 的公平唤醒/空闲拉取/抢占检查和 Starry 多线程 exec、MM 系统用例，
不新增仅断言常量的测试。固定资产清单必须记录环境值，不把相同 TOML 误写成相同调度策略。
不使用 profiling 耗时计分，最终仍以官方完整编译判定收益。取消环境变量并重新构建即可回退，无持久状态。

```bash
cargo xtask starry build \
  --config venuos/configs/build-riscv64-qemu-throughput.toml
```

ax-task 不在现有 std 允许列表中，第九轮 `--since` 实际通过的是 17 个已列入的依赖方，
不包含原先新增的私有边界单测。该未执行单测已移除，拒绝验证合并进现有真实 Fair 用例，
由公开构造入口证明；20 ms 下原有公平唤醒、Batch hrtick 和 Idle 进展部分已先行通过。
竞赛 throughput TOML 用既有 env 表显式记录请求值，避免仅依靠外部 shell 状态重建。

### 11.3 降低周期唤醒频率的独立候选

第十轮复用既有 `AX_SCHEDULER_TICK_MS=100`，配合 20 ms Fair 请求，
把周期维护与负载均衡回退从 10 ms 调为 100 ms。公平 hrtick、独立运行时 timer deadline
和单调时钟频率保持既有协议，不能把它解释为改变官方计时或降低睡眠时钟精度。
代价是只依赖周期回退的跨核平衡可能多等至 100 ms；这是 BuildStorm 吞吐配置的显式取舍。

初步采样的完整可解析前缀窗口为 profile 会话 200..900 s，共 13084 条有效内核记录，
属于完整编译的部分区间，不代表完整负载。timer_irq_handler 含栈样本 1616 条，
其中叶样本 587 条；该证据只支持继续量取中断相关成本，不用样本比例推算墙钟收益。
保留默认 tick 作为第九轮控制，单独冻结第十轮资产。
真实 Fair 唤醒/Idle/hrticks 和 kernel-timer 用例同时检查新参数下的进展及运行时期限，
没有确定收益或进展退化时回到原周期配置。

第九轮完整官方编译为 898.25 s，相比第八轮 896.48 s 未见收益，最终候选恢复默认 Fair 请求。
第十轮 kernel-timer 通过，但既有 `fair_wake_idle_sibling.rs` 的 SCHED_BATCH 唤醒断言失败，
证据为 `fair-round10-rv64.log`。100 ms tick 配置淘汰；不修改该断言，最终候选保持 10 ms。
