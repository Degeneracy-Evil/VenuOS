# VenuOS

兰州大学 Voyager-0B01 队参加 2026 年全国大学生计算机系统能力大赛操作系统设计赛（西北区域赛）的作品，项目编号 `proj62`。

VenuOS 是用 Rust 编写的 Linux 兼容内核。在 QEMU 模拟的 RISC-V64 和 LoongArch64 上，同一套系统调用实现可以运行使用 glibc 或 musl 的程序。项目以 TGOSKits 为基础，使用 ArceOS 提供的运行时和设备服务，在 StarryOS 上完善进程、虚拟内存、文件系统和资源隔离等功能。

**[系统设计报告（PDF）](docs/VenuOS.pdf)** · [官方评测历史](submission/eval/history.md) · [构建与兼容性说明](submission/README.md)

**讲解录像（百度网盘）**　<https://pan.baidu.com/s/1IqVe4s1icFCUjHE_eb2cxA?pwd=63bf> · [链接文本](VIDEO.txt)

## 查看项目开发历史

完整的 `main` 曾因超过 50 MB 被比赛平台拒收。比赛仓库按构建依赖裁剪并以源码快照同步，早期提交可在 [VenuOS 的 GitHub 仓库](https://github.com/Degeneracy-Evil/VenuOS) 查看。

| 分支提交记录 | 主要工作 |
| --- | --- |
| [main](https://github.com/Degeneracy-Evil/VenuOS/commits/main/) | 在 TGOSKits 基础上开展双架构开发，通过多核编译定位调度、缺页与页缓存开销 |
| [submission](https://github.com/Degeneracy-Evil/VenuOS/commits/submission/) | 从 main 同步构建所需源码，适配比赛工具链、内核直启和测试盘 |
| [submission-icount](https://github.com/Degeneracy-Evil/VenuOS/commits/submission-icount/) | 从 [submission 同步快照](https://github.com/Degeneracy-Evil/VenuOS/commit/b9c82749561c57c8c33a8834c3e0e303b26ab202) 继续开发，适配 QEMU 虚拟时钟并开展整盘回归 |
| [chen](https://github.com/Degeneracy-Evil/VenuOS/commits/chen/) | 并行验证 CAgent，比赛线[移植了进程限制、路径检查和回环 TCP 改动](https://github.com/Degeneracy-Evil/VenuOS/commit/95eba88884a34d4917e209fcb0e2d8e7c0923e5a) |

## 从一次文件读取认识系统

程序调用 `read(fd, buf, len)` 时，StarryOS 根据文件描述符找到打开的对象。普通文件读取先查页缓存，未命中时由文件系统定位磁盘块并向驱动提交请求。等待设备期间，调度器可以运行其他线程。复制到用户缓冲区时，内核还需要检查目标页的写权限并处理缺页。

| 要了解的行为 | 从这里读起 |
| --- | --- |
| 两种架构怎样装载内核和启动用户程序 | [ELF 装载地址修补](submission/patch-elf.py) · [StarryOS 入口](os/StarryOS/starryos/src/main.rs) · [初始化](os/StarryOS/kernel/src/entry.rs) |
| 系统调用怎样访问用户内存 | [文件读写](os/StarryOS/kernel/src/syscall/fs/io.rs) · [用户缓冲区](os/StarryOS/kernel/src/mm/access.rs) |
| 进程怎样共享内存、退出和回收 | [写时复制](os/StarryOS/kernel/src/mm/aspace/backend/cow.rs) · [等待子进程](os/StarryOS/kernel/src/syscall/task/wait.rs) |
| 资源由谁承担，进程能看到什么 | [控制组](components/ax-cgroup/src/) · [命名空间](os/StarryOS/kernel/src/namespace/) |
| 挂载、缓存和块设备怎样协作 | [挂载传播](fs/axfs-ng-vfs/src/mount/propagation.rs) · [页缓存](fs/ax-fs-ng/src/file/cache/) · [VirtIO 块驱动](drivers/ax-driver/src/virtio/block.rs) |
| 进程怎样交换消息和处理发送阻塞 | [进程间通信](os/StarryOS/kernel/src/ipc/) · [UNIX 域套接字](net/ax-net/src/unix/) |

## 构建比赛内核

准备 GNU Make、Python 3、Rust `nightly-2025-05-20` 和 `rust-src` 组件。工具链版本由 [rust-toolchain.toml](rust-toolchain.toml) 指定。首次构建需要能获取 `Cargo.lock` 中的依赖，离线构建需事先缓存依赖。

在仓库根目录执行以下命令。

```sh
make all
```

| 单独构建 | 根目录产物 | QEMU 目标 |
| --- | --- | --- |
| `make kernel-rv` | `kernel-rv` | RISC-V64 |
| `make kernel-la` | `kernel-la` | LoongArch64 |

[Makefile](Makefile) 为每个架构先编译并嵌入 [LTP 用户态监督器](submission/ltp-runner/src/main.rs)，再构建内核并修补 ELF 的物理装载地址和入口。可用 `readelf -h -l kernel-rv` 和 `readelf -h -l kernel-la` 检查产物。`make clean` 清理根目录的两个镜像。

运行比赛负载还需要对应架构的测试盘，仓库不含磁盘镜像。参见[本地启动与提交说明](submission/MAIN_SYNC_GUIDE.md)。比赛配置放宽了 VirtIO 块设备的宿主持久化屏障，建议使用独立测试盘快照。需要掉电持久性的场景应先恢复严格刷新语义。

## 优化与验证

| 模块 | 修改 | 本地对照结果 |
| --- | --- | --- |
| 共享挂载 | 先固定传播目标，再发布副本并恢复主从关系 | 每种架构和 C 库组合中，96 个脚本正常退出数从 [53 增至 78](submission/eval/ltp-p0-20261225.md)，再[增至 96](submission/eval/ltp-fs-cgroup-20261225.md) |
| 进程回收 | 等待任意子进程时先检查末项，不合格再完整扫描 | [回收 800 个已退出子进程](submission/eval/ltp-optimization-20261226.md)，RV 从 312.3 降至 26.4 ms，LA 从 337.8 降至 26.5 ms |
| 文件加载与块设备 | 合并冷读、限制推测映射，空闲时短暂轮询 | [每批响应增加 3 ms 延迟](submission/eval/ltp-cold-io-20261226.md)时，15 次中正常退出数在 RV 从 9 增至 15，LA 从 3 增至 15 |

[2026 年 12 月 26 日送测版本 `f34e0238`](submission/eval/progress-f34e0238.md) 的平台总分为 **2433.63**。4,841 条 LTP 计分记录均能匹配串口退出行，RV musl 缺少组结束标记。平台分数受实际覆盖范围影响。历史版本 `6b7a2af1` 的 2528.92 分包含[重复汇总计分](submission/eval/progress-20261226.md)。

如有平台导出的评测文件，可在仓库根目录提取得分、检查串口边界并查看分组耗时。

```sh
python3 submission/eval/collect_scores.py ~/upload/评测结果.txt
python3 submission/eval/audit_ltp.py ~/upload/评测结果.txt
python3 submission/eval/timing.py ~/upload/评测结果.txt
```

审计器遇到缺失的退出行或组结束标记时会返回 1。可用 `python3 -m unittest discover -s submission/eval -p 'test_*.py'` 运行日志工具单元测试。更多测试方法见[评测记录](submission/eval/README.md)。

## 团队与开源基础

- 队员为王之翼（队长）、范其涛、陈海攀，指导教师为刘刚。
- TGOSKits 原始说明保留了[中文版](README_CN.md)和[英文版](README_TGOSKits.md)。本仓库为裁剪后的比赛工作区，构建步骤以本页为准。
- 仓库根目录采用 [Apache-2.0](LICENSE)，各组件和第三方依赖保留各自的许可声明。
