#!/usr/bin/env bash
# Standalone userspace/BPF workspace; axbuild's package selector only sees the root workspace.
set -euo pipefail
repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
. "$repo/venuos/env.sh"
export PATH="$repo/tmp/axbuild/starry-host-tools/bin:$PATH"
arch=${1:?usage: build.sh riscv64|loongarch64 [build|clippy|test]}
mode=${2:-build}
case "$arch" in
riscv64) target=riscv64gc-unknown-linux-musl ;;
loongarch64) target=loongarch64-unknown-linux-musl ;;
*) echo "Unsupported architecture: $arch" >&2; exit 2 ;;
esac
case "$mode" in build|clippy|test) ;; *) echo "Unsupported mode: $mode" >&2; exit 2 ;; esac
if ! VENUOS_BPF_LINKER_REAL=$(command -v bpf-linker); then
    echo 'Missing bpf-linker; install with: cargo install bpf-linker --version 0.10.3 --locked' >&2
    exit 1
fi
export VENUOS_BPF_LINKER_REAL
export PATH="$repo/venuos/probes/syscalls/host-tools:$PATH"
cd "$repo/venuos/probes/syscalls"
if [ "$mode" = test ]; then
    # Root xtask cannot discover this separate workspace. This host component
    # test does not load BPF; target IRQ/ABI behavior remains a QEMU check.
    cargo test --locked -p venuos-profile --target x86_64-unknown-linux-gnu
elif [ "$mode" = clippy ]; then
    cargo clippy --locked --release --target "$target" \
        --config "target.$target.linker=\"$arch-linux-musl-gcc\"" \
        --config "target.$target.rustflags=[\"-Ctarget-feature=+crt-static\",\"-Cforce-frame-pointers=yes\"]" -- -D warnings
    # Match aya-build's BPF target and architecture cfg; lint the bytecode too.
    RUSTFLAGS="--cfg=bpf_target_arch=\"$arch\" -Cdebuginfo=2 -Clink-arg=--btf" \
        cargo clippy --locked --release -p venuos-profile-ebpf \
        --target bpfel-unknown-none -Z build-std=core -- -D warnings
else
    cargo build --locked --release --target "$target" \
        --config "target.$target.linker=\"$arch-linux-musl-gcc\"" \
        --config "target.$target.rustflags=[\"-Ctarget-feature=+crt-static\",\"-Cforce-frame-pointers=yes\"]"
fi
