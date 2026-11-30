#!/usr/bin/env bash
# Profile an official image copy. Output is observability data, never a timing baseline.
set -euo pipefail
repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
. "$repo/venuos/env.sh"
arch=${1:?usage: profile-official.sh riscv64|loongarch64 [--smoke]}
mode=${2:-full}
case "$mode" in full|--smoke) ;; *) echo "Unknown mode: $mode" >&2; exit 2 ;; esac
case "$arch" in
riscv64) target=riscv64gc-unknown-linux-musl; short=rv; cpus=8; disk=virtio-blk-device,drive=disk0,bus=virtio-mmio-bus.0; net=virtio-net-device ;;
loongarch64) target=loongarch64-unknown-linux-musl; short=la; cpus=12; disk=virtio-blk-pci,drive=disk0; net=virtio-net-pci ;;
*) echo "Unsupported architecture: $arch" >&2; exit 2 ;;
esac
bash "$repo/venuos/probes/syscalls/build.sh" "$arch"
run=$(mktemp -d "$repo/venuos/logs/official-profile-${arch}-XXXXXX")
cp --reflink=auto --sparse=always "$HOME/sdcard-${short}-pub.img" "$run/rootfs.img"
# Replay the official image's pending journal before offline inode allocation.
# Otherwise the guest's mount recovery can overwrite debugfs-created inodes.
fsck_status=0
e2fsck -fy "$run/rootfs.img" > "$run/fsck.log" 2>&1 || fsck_status=$?
if (( fsck_status & ~3 )); then
    cat "$run/fsck.log" >&2
    exit "$fsck_status"
fi
binary="$repo/venuos/probes/syscalls/target/$target/release/venuos-profile"
if readelf -l "$binary" | grep -q INTERP; then
    echo 'The official image requires a static probe binary' >&2; exit 1
fi
debugfs -w "$run/rootfs.img" -R "write $binary /venuos-profile"
python3 - "$arch" "$cpus" "$disk" "$net" "$mode" "$run" <<'PY'
import json,pathlib,sys
arch,cpus,disk,net,mode,run=sys.argv[1:]
# JSON strings and arrays are valid TOML strings and arrays for these values.
args=['-nographic','-m','8G','-smp',cpus,'-no-reboot','-cpu','rv64' if arch=='riscv64' else 'la464',
      '-drive','id=disk0,if=none,format=raw,file=unused.img','-device',disk,
      '-device',net+',netdev=net0','-netdev','user,id=net0']
if arch=='riscv64':args+=['-bios','default']
command='/bin/sh /glibc/buildstorm_testcode.sh'
if mode=='--smoke':command="/bin/sh -c 'test -d /work/tgoskits && uname -m'"
command='/venuos-profile --latency --sample-every 1024 -- '+command+r" && printf 'VENUOS_OFFICIAL_%s\n' PASS"
if mode=='--smoke':
    negative="! /venuos-profile -- /bin/false >/tmp/venuos-profile-failure.log 2>&1 && grep -q 'workload failed' /tmp/venuos-profile-failure.log && "
    command='/venuos-profile && /venuos-profile --latency --sample-every 1 && '+negative+command
command="{ "+command+r"; } || { printf 'VENUOS_OFFICIAL_%s\n' FAIL; false; }"
timeout=600 if mode=='--smoke' else 10800
text='args = '+json.dumps(args)+'\nuefi = '+str(arch=='loongarch64').lower()+'\nto_bin = true\ntimeout = '+str(timeout)+'\n'
text+='fail_regex = '+json.dumps([r'(?i)\bpanic(?:ked)?\b', '(?m)^Error:', 'BUILDSTORM_COMPILE mode=multi ok=false', r'(?m)^VENUOS_OFFICIAL_FAIL\r?$'])+'\n'
text+='[[shell_check_steps]]\nshell_prefix = "# "\nshell_cmd = '+json.dumps(command)+'\nsuccess_regex = '+json.dumps([r'(?m)^VENUOS_OFFICIAL_PASS\r?$'])+'\n'
(pathlib.Path(run)/'qemu.toml').write_text(text)
(pathlib.Path(run)/'mode.txt').write_text('profiling; never use this elapsed_s as an uninstrumented baseline\n')
PY
# Pin the emulator independently from the qperf opt-in environment.
export PATH="$HOME/opt/qemu-10.0.2/bin:$PATH"
git rev-parse HEAD > "$run/commit.txt"
git diff -- os/StarryOS/kernel > "$run/kernel-working-tree.patch"
sha256sum "$binary" "$HOME/sdcard-${short}-pub.img" "$run/rootfs.img" > "$run/inputs.sha256"
cargo xtask starry test qemu \
    --build-config "$repo/venuos/configs/build-${arch}-qemu.toml" \
    --qemu-config "$run/qemu.toml" --rootfs "$run/rootfs.img" 2>&1 | tee "$run/console.log"
case "$arch" in
riscv64) kernel_target=riscv64gc-unknown-none-elf ;;
loongarch64) kernel_target=loongarch64-unknown-none-softfloat ;;
esac
sha256sum "$repo/target/$kernel_target/release/starryos" > "$run/kernel.sha256"
if [ "$mode" = full ]; then
    grep -q 'BUILDSTORM_TOOLCHAIN ok' "$run/console.log"
    grep -q 'BUILDSTORM_MINIBUILD ok' "$run/console.log"
    grep -q 'BUILDSTORM_COMPILE mode=multi ok=true' "$run/console.log"
fi
echo "Profiling output: $run"
