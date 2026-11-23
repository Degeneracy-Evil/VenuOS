# RISC-V 可执行内容发布实验

## 1. 用户态返回成本

本实验针对 BuildStorm 的 RISC-V 差距，检查 `UserContext::run_unchecked` 每次返回用户态的
`fence.i` 是否造成重复同步。目标是在保持 Linux 可执行内容可见性与任务迁移语义的同时，
让没有代码更新且没有迁移的返回复用已有同步。默认构建和其他操作系统继续使用原入口。

### 1.1 语义依据

固定对照 Linux 6.12.116 的 `arch/riscv/mm/cacheflush.c`：可执行 PTE 发布、调试写入与
显式刷新需要同步；普通 uaccess 不隐式代替用户的自修改代码刷新责任。
Linux 以 MM stale mask、活动 CPU 和迁移检查完成此职责。本实验先采用更保守的全 hart 广播，
不复制 MM 活动集合，也不复用忽略错误的 HAL 普通 IPI 广播。

[SBI RFENCE](https://docs.riscv.org/reference/sbi/ext-rfence.html) 提供固件侧远端指令同步；
[hart mask 编码](https://docs.riscv.org/reference/sbi/binary-encoding.html) 的 base=-1
表示固件域中全部可用 hart，不能将逻辑 CPU 编号直接当作 hart ID。
OpenSBI v1.5.1 的 [TLB 同步实现](https://github.com/riscv-software-src/opensbi/blob/v1.5.1/lib/sbi/sbi_tlb.c)
在本地处理后递减发送者完成计数，等待时处理本 hart 队列以避免交错等待死锁。
发布前执行 `fence w,o`，本地执行 `fence.i`，检查 SBI 返回，再发布同步代际。
固件远端处理不依赖被屏蔽的 S-mode 软件中断，允许持有现有 IRQ-save PTE 锁。

### 1.2 替代方案

保留每次返回刷新作为默认和回退基线；单纯删除刷新或只检查全局计数不能覆盖正在用户态执行的
远端 CPU，因此不采用。Linux 式逐 MM 活动掩码可进一步减少广播，但需要 MM 生命周期与切换协议
扩展，先不引入。关闭 frame pointer 会损失诊断能力，不用它替代本实验。

## 2. 发布与进入协议

`ax-hal::cache::published_user` 独占全局发布代际；`UserInstructionCache` 是每个运行时用户上下文
拥有的派生观察值，保存上次进入时的 CPU 和代际。它不创建第二个 CPU 当前上下文来源。

### 2.1 内容发布

`synchronize` 先完成本地与全部可用 hart 的同步，随后以 Release 推进代际。
代际在 u64::MAX 饱和，饱和后每次进入都刷新，不允许回绕导致旧值被误认。
RFENCE 缺失或执行失败时停止发布并给出明确内核错误，不发布未经同步的可执行 PTE。
该特性要求 SBI RFENCE 固件，不声明为全部 RISC-V 板卡支持。

Starry 的 `sync_user_icache` 在特性开启时路由到该协议，默认仍调用原本地原语。
所有显式内容同步点一并迁移：单页与批量可执行 PTE、地址空间写入、proc mem、ptrace
软件断点、uprobe arm/disarm 与用户 out-of-line 指令复制，以及内核模块装载。`riscv_flush_icache` 的 LOCAL 路径本地同步并发布代际，GLOBAL
路径同步全域。exec 初始绑定和 MM 刷新再做一次全域同步，覆盖最后的重定位和栈写入。

### 2.2 用户态进入

现有安全 `UserExecutionContext::bind` 保留每次返回刷新。新增 unsafe 绑定明确要求操作系统
采用完整发布协议；仅 Starry 的默认关闭特性选择该绑定。上下文不实现 Send/Sync。
准备返回仍执行全部调度、MM、根页表、FP 和 IRQ 检查；最终 IRQ-off 窗口内用既有 `CpuPin`
观察当前 CPU，代际变更、首次进入或迁移时执行本地刷新。CPU pin 借用在原始入口之前结束，
不跨用户态执行与可能的迁移保留 CPU 区域引用。

原始 `run_unchecked_after_instruction_sync` 只免去已由调用方证明的指令同步，其他异常分派与
寄存器检查共用原实现。并发发布若发生在代际读取之后，固件广播覆盖活动 hart；尚未启动或
恢复的 hart 由首次进入与 CPU 变更检查覆盖。LOCAL 刷新只承诺当前调用者；其他线程仍需遵循
用户程序的跨线程自修改代码协议。后续迁移总会在目的 CPU 刷新。

## 3. 验证与回退

这是涉及 unsafe、固件和并发的新机制，实验分支验证不能替代合入前的独立领域审查。
不修改 someboot 启动顺序、硬件线程映射、陷阱帧布局或官方计时方式。

### 3.1 行为证明

复用真实 exec-cache 的共享/私有 32 页内核写入后重取指，MM ktest、解释器按需驻留与
多线程执行回归。代际跳过、变更、迁移和饱和需要通过实际执行的运行时测试验证。
QEMU 可以证明装配、SBI 调用返回和功能进展，不能证明实体非一致指令缓存；实体板卡证据仍缺。
分别记录默认与可选配置 Clippy、固定内核和完整 BuildStorm 筛选，收益不足时移除候选。

### 3.2 回退边界

取消 `venuos-riscv-published-icache` 并重建即可恢复每次返回 `fence.i`，没有持久数据迁移。
性能筛选使用第八轮默认 Fair/tick，避免混入已淘汰的调度实验。最终比较仍要求同核、冷私有磁盘、
相同 QEMU 与用户镜像，且不并发构建或采样。

Linux 参考内核已通过同一增强 C 用例：共享/私有各 32 页、远端执行、LOCAL 后迁移及非法 flags 拒绝，
证据 `linux-exec-cache-round11-rv64/proof.json`。既有 Starry 对 end<start 的额外拒绝与 Linux
6.12.116 忽略范围的行为不同，本实验保留该历史差异，未宣称完全修复 flush syscall 兼容性。

### 3.3 部分写入失败

`AddrSpace::write` 可以先修改一个可执行页，再因下一页不存在而返回错误。
`ExecutableWritePublication` 在独占 MM 借用结束之前同步已写入前缀，避免成功路径之外遗漏发布。
既有进入观察 ktest 增加真实两页范围、首个 resident RWX 页与缺失第二页，先确认返回错误和首四字节
确实变化，再检查先前同步观察必须失效。`partial-code-write-red.log` 在加入守卫前明确命中
`partial executable writes must synchronize on error`；`partial-code-write-green.log` 的同一用例
及全部 251 项通过。没有改判定或依赖分配失败概率。默认构建不生成该实验守卫。
