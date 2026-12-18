# 比赛提交分支

本分支用于同步到比赛 GitLab，采用单快照（orphan）历史以绕开仓库体积限制；
完整开发历史和证据材料保留在 GitHub `main`/开发分支，不在这里。

## 目录约定

- `Makefile`：入口目标 `make all` 构建两个内核并以 ELF 形式放到根目录
  `kernel-rv` 和 `kernel-la`。
- `submission/configs/`：比赛提交专用 Starry 构建配置，保留选定性能 feature，
  去掉 `codegen-units=1` 和大内联阈值等耗时的编译参数。
- `submission/cargo-config.toml`：上游 `.cargo/config.toml` 的可见副本（去掉
  本地 `include` 扩展项）。评测 clone 会过滤隐藏目录，`make` 在构建前把它复制到
  `.cargo/config.toml`。
- `submission/sync_submission.py`：从主开发分支重新生成本分支，并应用提交侧的
  编译配置裁剪。
- `rust-toolchain.toml`：只保留 `rust-src` 和 `llvm-tools` 组件，不再下载无关
  target 和 clippy/rustfmt。
- 其余目录仅包含编译 `starryos` 所需工作区依赖闭包、对应配置和
  `venuos/patches` 补丁源码；隐藏目录、文档/图片、apps、benchmarks、
  test-suit 和结果归档均已移除。

## 编译资源调整

评测机首次构建时曾因最终 `starryos` 的 fat LTO + `codegen-units=1` +
`debuginfo=2` 被 `SIGKILL`（典型为容器内存限制）。提交分支做以下调整：

- `Makefile` 导出 `CARGO_PROFILE_RELEASE_LTO=false`、
  `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16`、`CARGO_PROFILE_RELEASE_DEBUG=0`；
- `sync_submission.py` 同步后把 `scripts/axbuild/src/starry/build.rs` 的
  `STARRY_SYMBOLIZATION_RUSTFLAGS` 改为 `-Cdebuginfo=0 -Cstrip=debuginfo`；
- 使用 `submission/configs/` 中不带 `-Ccodegen-units=1`/内联阈值的同 feature 配置。

`os-server` 实测（2026-09-04 工具链，清理 `target` 后 `make all`）：
约 116 s、峰值 RSS 约 2.05 GiB，成功生成 `kernel-rv`（20 MiB）和
`kernel-la`（17 MiB）。镜像预装的 `nightly-2025-05-20` 无法使用：
`Cargo.lock` 中 `cargo-platform 0.3.3` 已要求 rustc 1.91，而该工具链为 1.89。

## 后续同步主分支

在本分支工作树中执行（本地仓库需能访问 `main`）：

```sh
git switch submission
python3 submission/sync_submission.py --source main --commit
git push eduxiji submission:main
```

脚本按 `tg-xtask` 与 `starryos` 的路径依赖闭包重新计算保留目录，重写
根 `Cargo.toml` 的 `members` 列表，重新生成根 `rust-toolchain.toml` 和
`submission/cargo-config.toml`，并自动重新应用 `axbuild` 的调试信息裁剪。
不执行 `git merge main`，因此不需要处理无关历史合并和删除文件回流。
只属于本分支的 `Makefile` 和 `submission/` 文件会自动保留。

## 构建

```sh
make all
```

RV64 使用 `submission/configs/build-riscv64.toml`，LA64 使用
`submission/configs/build-loongarch64.toml`。构建产物需要与评测环境一致时，
请在对应 QEMU/Rust 工具链环境中验证。
