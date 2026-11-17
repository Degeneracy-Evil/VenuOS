# Venuos 持续集成

## 1. 开发门禁

本库从文件导入 TGOSKits，远端为私有仓库，既没有上游的运行器池，也没有同名 GHCR 镜像。
[工作流](../.github/workflows/venuos.yml) 在 push、pull_request 和手动触发时执行，权限仅为
`contents: read`。在分支保护中选择稳定的 `Venuos CI result` 作为必需检查。

### 1.1 静态检查

`preflight` 在 Ubuntu 托管运行器调用 `scripts/check-ci.sh`，检查相对本库导入提交的完整接缝差异、
Venuos shell 语法和构建配置 TOML。checkout 拉取完整历史，不把缺失的上游 Git 历史当作基线。
纯文档修改到此结束；其余修改继续运行 `cargo fmt --all -- --check` 和
`cargo xtask sync-lint --since <base>`、`cargo xtask clippy --since <base>` 和
`cargo xtask test --since <base>`，由项目工具选择已提交差异影响的软件包、功能组合及标准库测试允许列表。
PR 使用 base SHA，普通 push 使用 before SHA；新分支首次 push 和手动运行使用本库导入提交。

### 1.2 双架构验证

`starry` 矩阵先在一次性托管宿主机释放 Android、.NET 等未使用 SDK 的空间，再以 Docker
运行 `scripts/ci-starry.sh`。仓库、Cargo registry 和 Git 依赖缓存挂入容器，
容器退出后恢复缓存目录所有权。两架构独立执行
`cargo xtask starry build --config venuos/configs/build-<arch>-qemu.toml`，保留竞赛内核产物后运行
`cargo xtask starry test qemu --arch <arch> -c qemu/system/test-mprotect-maywrite`。
默认还运行 `bpf-percpu-read`，随后执行 `cargo xtask ktest qemu -p starry-kernel --arch <arch>`。
这些检查分别保护 BuildStorm 工具链的映射权限、per-CPU map 用户态布局和 BPF 执行上下文，沿用已有成功、失败判定。
随后安装 musl Rust target 与固定版本 bpf-linker，检查独立探针工作区的格式、用户态及 BPF 字节码 Clippy，
再运行 `venuos/probes/syscalls/check.sh <arch>`，验证 CPU helper、TGID/TID、8000 次计数、全部延迟配对和子命令失败传播。
手动运行时勾选 `full_suite`，改为执行两架构完整 Starry QEMU 套件。

竞赛内核作为私有仓库 Actions artifact 保留七天，上传发生在测试成功之后。QEMU 回归使用测试套件的
构建配置和 Alpine 根盘，不等价于官方镜像下的 PCI 接线、12 核 SMP 或性能验证。

便宜检查还执行 `test_qemu_pinning.py` 的宿主回归，保护完整物理核租约、NUMA 容量限制和逐线程 affinity。

## 2. 环境与维护

工作流使用公开的 `rcore-os/tgoskits-container`，按 OCI digest 固定，不从私有库名称推导镜像名，
也不需要新增 secret。镜像提供交叉工具链、QEMU 和构建依赖；Rust 版本仍由根
`rust-toolchain.toml` 选择。托管运行器缓存按检查和架构隔离，不分配上游自托管运行器。

### 2.1 上游任务

原 `ci.yml` 在本库跳过，由 Venuos CI 接管；Starry Apps、Docs Pages 和 Container Images 的入口
仅允许 `rcore-os/tgoskits` 执行。Benchmarks、Axvisor Nightly 和 Release-plz 已有同等仓库限制。
本库因此不自动发布 crates、容器或 Pages，也不在定时任务中检出不存在的 `dev` 分支。
这些上游路径已登记到接缝台账；竞赛检查逻辑继续放在 `venuos/`。

### 2.2 计时与升级

BuildStorm 完整编译和三轮中位数按 [DEVELOPMENT.md](DEVELOPMENT.md) §7、
[BUILDSTORM.md](BUILDSTORM.md) 的固定环境在本地执行，不从共享托管运行器推导性能分数。
需要更新环境时，核对公开镜像的 digest 并修改工作流中的两处引用，再运行两架构验证；
若 Rust 工具链更新，镜像中未预装的版本会由 rustup 按仓库配置安装。

本地检查工作流可使用 `actionlint -shellcheck='' -ignore 'both "username" and "password" must be specified' .github/workflows/venuos.yml`。
此处仅忽略匿名 registry 用户名未配密码的检查：GitHub runner 支持该写法，空密码表达式会被服务端拒绝。
