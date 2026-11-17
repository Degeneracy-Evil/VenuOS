#!/usr/bin/env bash
# Exercise the standalone probe using axbuild's external Starry QEMU case entry.
set -euo pipefail
repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
. "$repo/venuos/env.sh"
arch=${1:?usage: check.sh riscv64|loongarch64}
case "$arch" in
riscv64) target=riscv64gc-unknown-linux-musl; cpus=8 ;;
loongarch64) target=loongarch64-unknown-linux-musl; cpus=12 ;;
*) echo "Unsupported architecture: $arch" >&2; exit 2 ;;
esac
bash "$repo/venuos/probes/syscalls/build.sh" "$arch"
run=$(mktemp -d "$repo/venuos/logs/probe-${arch}-XXXXXX")
image="$repo/target/axbuild/rootfs/rootfs-${arch}-alpine.img"
test -f "$image" || cargo xtask starry rootfs --arch "$arch"
cp --reflink=auto --sparse=always "$image" "$run/rootfs.img"
binary="$repo/venuos/probes/syscalls/target/$target/release/venuos-profile"
debugfs -w "$run/rootfs.img" -R "write $binary /usr/bin/venuos-profile"

python3 - "$arch" "$cpus" "$repo" "$run" <<'PY'
import pathlib,sys
arch,cpus,repo,run=sys.argv[1:]
# Start from the same tested device setup as the existing Aya demo.
text=(pathlib.Path(repo)/'apps/starry/ebpf/profile'/f'qemu-{arch}.toml').read_text()
text=text[:text.index('[[shell_check_steps]]')]
text=text.replace('"512M"','"2G"').replace('timeout = 240','timeout = 600')
text=text.replace('args = [',f'args = ["-smp", "{cpus}",')
text=text.replace('"(?m)^PROFILE_FAIL"','"(?m)^Error:"')
text+='''
[[shell_check_steps]]
shell_prefix = "root@starry:"
shell_cmd = "/usr/bin/venuos-profile && /usr/bin/venuos-profile --latency --sample-every 1 && /usr/bin/venuos-profile -- /bin/echo VENUOS_WORKLOAD_OK && ! /usr/bin/venuos-profile -- /bin/false >/tmp/venuos-profile-failure.log 2>&1 && grep -q 'workload failed' /tmp/venuos-profile-failure.log && printf 'VENUOS_PROBE_CHECK_%s\\n' PASS"
success_regex = ["(?m)^VENUOS_PROBE_CHECK_PASS\\r?$"]
'''
(pathlib.Path(run)/'qemu.toml').write_text(text)
PY
cargo xtask starry test qemu \
    --build-config "$repo/venuos/configs/build-${arch}-qemu.toml" \
    --qemu-config "$run/qemu.toml" --rootfs "$run/rootfs.img"
