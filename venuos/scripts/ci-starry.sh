#!/usr/bin/env bash
# Run inside the public build image, with the repository mounted at /workspace.
set -euo pipefail
arch=${1:?architecture is required}
full_suite=${2:-false}
case "$arch" in riscv64|loongarch64) ;; *) echo "Unsupported architecture: $arch" >&2; exit 2 ;; esac
cd /workspace
git config --global --add safe.directory /workspace
bash scripts/test/ci_disk_usage.sh before-build
cargo xtask starry build --config "venuos/configs/build-${arch}-qemu.toml"
mkdir -p venuos/logs/ci-kernels
find target -maxdepth 4 -path '*/release/starryos*' -type f \
    -exec cp --parents '{}' venuos/logs/ci-kernels/ \;
bash scripts/test/ci_disk_usage.sh before-regression
if [ "$full_suite" = true ]; then
    cargo xtask starry test qemu --arch "$arch"
else
    cargo xtask starry test qemu --arch "$arch" -c qemu/system/test-mprotect-maywrite
    cargo xtask starry test qemu --arch "$arch" -c qemu/system/bpf-percpu-read
fi
cargo xtask ktest qemu -p starry-kernel --arch "$arch"
case "$arch" in
riscv64) probe_target=riscv64gc-unknown-linux-musl ;;
loongarch64) probe_target=loongarch64-unknown-linux-musl ;;
esac
rustup target add "$probe_target"
export PATH="$PWD/tmp/axbuild/starry-host-tools/bin:$PATH"
if ! command -v bpf-linker >/dev/null 2>&1; then
    cargo install bpf-linker --version 0.10.3 --locked --root "$PWD/tmp/axbuild/starry-host-tools"
fi
cargo fmt --manifest-path venuos/probes/syscalls/Cargo.toml --all --check
bash venuos/probes/syscalls/build.sh "$arch" clippy
bash venuos/probes/syscalls/check.sh "$arch"
bash scripts/test/ci_disk_usage.sh after-regression
