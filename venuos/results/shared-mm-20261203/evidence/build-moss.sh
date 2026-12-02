#!/usr/bin/env bash
set -euo pipefail
d=$(dirname "$(realpath "$0")")
unset http_proxy HTTP_PROXY https_proxy HTTPS_PROXY all_proxy ALL_PROXY CARGO_HTTP_PROXY RUSTUP_DIST_SERVER RUSTUP_UPDATE_ROOT
export NO_PROXY='*' no_proxy='*' RUSTUP_HOME="$d/rustup" CARGO_HOME="$d/cargo"
export RUSTUP_TOOLCHAIN=nightly-2025-05-20 CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=12
rustup set auto-self-update disable
tool=$(rustc --print sysroot)
export PATH="$tool/lib/rustlib/x86_64-unknown-linux-gnu/bin:$HOME/opt/riscv64-linux-musl-cross/bin:$HOME/.cargo/bin:$PATH"
cd -P "$d/MossOS"
export SOURCE_DATE_EPOCH="$(git log -1 --format=%ct)"
rustc --version --verbose
make SITE_INIT=y SMP=12 RUST_OBJDUMP="$tool/lib/rustlib/x86_64-unknown-linux-gnu/bin/llvm-objdump" RUST_OBJCOPY="$tool/lib/rustlib/x86_64-unknown-linux-gnu/bin/llvm-objcopy" RUST_LLD="$tool/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld" kernel-rv
sha256sum kernel-rv
