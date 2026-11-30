# SFENCE 模型诊断

这些资产用于 [剩余差距调查](../../SFENCE-RESIDUAL-20261129.md)。它们改变诊断 QEMU 的失效精度，并校准独立的观测工具；Venuos 生产内核和官方评测入口保持原样。

## 1. 诊断二进制

`qemu-10.0.2.patch` 面向本机官方 10.0.2 La-patch 源码，新增默认关闭的 `x-sfence-page` 属性。该属性不加入 ISA 字符串，也不改变 Svvptc 声明；实验始终另外显式设置 `svvptc=on`。

### 1.1 源码边界

[source-inputs.json](source-inputs.json) 保存五个被修改文件的前后 SHA-256，以及原始官方和本轮诊断二进制的摘要。复现前先核对源码文件；其他版本的同名源码不自动视为等价。原始源码获取与工具链见 [环境记录](../../ENVIRONMENT.md)。

应在独立源码副本和新构建目录操作，保留官方安装。复制时保留符号链接并排除原 `build/`，在副本中应用补丁后构建；本轮使用的配置为：

```sh
/path/to/copied-qemu/configure \
  --target-list=riscv64-softmmu --enable-slirp --enable-plugins \
  --disable-docs --disable-werror --disable-tools \
  --disable-guest-agent --disable-user
ninja -j32 qemu-system-riscv64
```

配置命令从新构建目录运行。正式实验还通过 `-L` 指向原官方 QEMU 的固件目录，运行前后校验 `opensbi-riscv64-generic-fw_dynamic.bin`；不使用新构建偶然找到的其他 OpenSBI。

### 1.2 真实页表校准

`layout.ld` 将复位跳转桩放在 DRAM 基址，并把运行代码移到与测试页不同的软件 TLB 索引，防止代码取指偶然驱逐目标数据项。`translation.S` 创建 Sv39 页表并修改已缓存的映射，验证目标页、VA 0、全地址刷新和 U 模式权限拒绝。无关页保留是当前按页模型的辨识信号，不是要求所有 RISC-V 实现必须保留无关缓存。`calibrate.py` 另将目标和全地址 SFENCE 替换为 NOP，要求同一程序以失败退出。

校准统一通过 Python 3 执行，编译的是独立汇编探针及 QEMU 插件，不涉及 ArceOS 或 StarryOS 构建。

```sh
python3 venuos/experiments/sfence-model/calibrate.py \
  --qemu /path/to/diagnostic/qemu-system-riscv64 \
  --official-qemu /path/to/official/qemu-system-riscv64 \
  --qemu-source /path/to/copied-qemu \
  --output /path/to/new-calibration-directory
```

校准还依赖 `clang`、项目固定工具链内的 `rust-lld`/`llvm-nm`、`cc`、GLib 和 `pkg-config`。源码、编译命令、二进制与结果摘要均由入口保存。

## 2. 独立计数

`syscalls.c` 通过 QEMU 插件 API 观察真实指令执行，必须在计时完成后单独运行。它只读观测当前可信编译负载的寄存器和 clone3 参数；不作为通用不可信访客服务使用。

### 2.1 边界与校准

窗口默认匹配 PC `0x10000` 上的两个不同 ADDI 标记，`begin_pc/end_pc` 可指定独立校准地址。ECALL 按 U/S/M 权限区分，只有 U 模式才记为系统调用；SFENCE、SINVAL、FENCE.I 按编码和权限累计，不按名称猜测缓存 miss。`sfence_all/page` 与 `sinval_all/page` 只区分 `rs1=x0` 与地址形式，未按 `rs2` 拆分 ASID。

`syscall-calibration.S` 用已知寄存器值和返回状态，核对窗口外调用排除、U/M 分离、精确次数、参数读取和父进程返回。U 模式样本包含同一上下文的子进程式零返回及后续父返回，要求观察器保留父进程待匹配记录；另验证 clone3 参数不可读时的缺口计数。

### 2.2 匹配限制

父返回键为页表根 PPN、用户 SP、TP 和继续执行的 PC，匹配成功后记录正 PID 或负错误码；子进程的零返回不消耗父记录。`pending/collisions` 必须公开，计数未闭合时不能把缺少返回当作调用失败。该键不能替代完整任务生命周期身份，遇到死亡与根页表复用时存在限制。

clone3 的首八字节是进入指令时的只读观察，指针无效或可读长度不足会单独计数；用户并发修改参数时不保证等于内核最终消费值。`ignored_child_returns` 只统计命中已有父键的零返回，不是全部子进程数量。采样窗口外与无法匹配的返回不进行猜测补全。
