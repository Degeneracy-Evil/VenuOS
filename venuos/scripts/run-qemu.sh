#!/usr/bin/env bash
# Boot a kernel in the selected QEMU and log serial (STLBPS repair by default).
#
# Usage:
#   venuos/scripts/run-qemu.sh --arch la64 --kernel starry --image <raw ext4 image> [options]
#
#   --arch rv64|la64          target architecture (default: la64)
#   --kernel starry|linux     which kernel to boot (default: starry)
#   --image PATH              root filesystem image, mounted with -snapshot (required)
#   --smp N                   vCPU count (default: 8 for rv64, 12 for la64)
#   --mem SIZE                guest memory (default: 8G)
#   --disk virtio|nvme        disk wiring (default: virtio, the published grader style)
#   --kernel-bin PATH         kernel binary; defaults to the last `cargo xtask starry build`
#   --initrd PATH             initramfs for rv64 starry / linux
#   --append "cmdline"        kernel command line (Linux only)
#   --cmd "cmds"              newline separated commands to send to the guest shell
#   --wait SECONDS            time to wait before sending --cmd (default: 60)
#   --timeout SECONDS         hard wall-clock limit (default: 900)
#   --log PATH                serial log path (default: venuos/logs/qemu-<arch>-<time>.log)
#   --dry-run                 print the QEMU command line only
#
# Environment:
#   QEMU_BIN_DIR  directory holding qemu-system-* (default: ~/opt/qemu-10.0.2-stlbps/bin)
#   OVMF_CODE     LoongArch OVMF code.fd (default: /tmp/ostool/ovmf/loongarch64/code.fd)
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
qemu_dir="${QEMU_BIN_DIR:-$HOME/opt/qemu-10.0.2-stlbps/bin}"
ovmf_code="${OVMF_CODE:-/tmp/ostool/ovmf/loongarch64/code.fd}"

arch=la64
kind=starry
image=""
smp=""
mem=8G
disk=virtio
kernel_bin=""
initrd=""
append=""
guest_cmd=""
wait_secs=60
timeout_secs=900
log=""
dry_run=0

die() { echo "run-qemu: $*" >&2; exit 1; }

while [ $# -gt 0 ]; do
    case "$1" in
    --arch) arch=$2; shift 2 ;;
    --kernel) kind=$2; shift 2 ;;
    --image) image=$2; shift 2 ;;
    --smp) smp=$2; shift 2 ;;
    --mem) mem=$2; shift 2 ;;
    --disk) disk=$2; shift 2 ;;
    --kernel-bin) kernel_bin=$2; shift 2 ;;
    --initrd) initrd=$2; shift 2 ;;
    --append) append=$2; shift 2 ;;
    --cmd) guest_cmd=$2; shift 2 ;;
    --wait) wait_secs=$2; shift 2 ;;
    --timeout) timeout_secs=$2; shift 2 ;;
    --log) log=$2; shift 2 ;;
    --dry-run) dry_run=1; shift ;;
    -h | --help) sed -n '2,30p' "$0"; exit 0 ;;
    *) die "unknown option: $1" ;;
    esac
done

case "$arch" in
rv64)
    qemu="$qemu_dir/qemu-system-riscv64"
    rel=riscv64gc-unknown-none-elf
    : "${smp:=8}"
    ;;
la64)
    qemu="$qemu_dir/qemu-system-loongarch64"
    rel=loongarch64-unknown-none-softfloat
    : "${smp:=12}"
    ;;
*) die "unsupported --arch: $arch" ;;
esac

[ -x "$qemu" ] || die "missing $qemu (see venuos/ENVIRONMENT.md for the selected QEMU installation)"
[ -n "$image" ] || die "--image is required"
[ -f "$image" ] || die "image not found: $image"

if [ -z "$kernel_bin" ]; then
    case "$kind" in
    starry) kernel_bin="$repo_root/target/$rel/release/starryos.bin" ;;
    linux) die "--kernel linux needs --kernel-bin <Image|vmlinux>" ;;
    esac
fi
[ -f "$kernel_bin" ] || die "kernel not found: $kernel_bin"

if [ -z "$initrd" ] && [ "$arch" = rv64 ]; then
    candidate="${kernel_bin%.bin}.initramfs.cpio"
    [ -f "$candidate" ] && initrd=$candidate
fi

if [ -z "$log" ]; then
    mkdir -p "$repo_root/venuos/logs"
    log="$repo_root/venuos/logs/qemu-$arch-$kind-$(date +%Y%m%d-%H%M%S).log"
fi

args=()
case "$arch" in
rv64)
    args+=(-machine virt -cpu rv64 -bios default)
    ;;
la64)
    args+=(-machine virt -cpu la464)
    ;;
esac
args+=(-nographic -m "$mem" -smp "$smp" -no-reboot)

# Disk wiring: the published grader uses virtio-blk. RISC-V gets
# `virtio-blk-device` on the MMIO bus, LoongArch gets `virtio-blk-pci`; the
# PCI transport has been available since the M3.5 driver work
# (`venuos/GOALS.md`), so `--disk nvme` is only a fallback for comparison runs.
args+=(-drive "id=disk0,if=none,format=raw,file=$image,snapshot=on")
case "$disk" in
virtio)
    if [ "$arch" = rv64 ]; then
        args+=(-device virtio-blk-device,drive=disk0,bus=virtio-mmio-bus.0)
    else
        args+=(-device virtio-blk-pci,drive=disk0)
    fi
    ;;
nvme)
    args+=(-device nvme,drive=disk0,serial=tgoskits,max_ioqpairs=64,msix_qsize=65)
    ;;
*) die "unsupported --disk: $disk" ;;
esac

if [ "$arch" = rv64 ]; then
    args+=(-device virtio-net-device,netdev=net -netdev user,id=net)
else
    args+=(-device virtio-net-pci,netdev=net -netdev user,id=net)
fi

case "$kind" in
starry)
    if [ "$arch" = rv64 ]; then
        args+=(-kernel "$kernel_bin")
        [ -n "$initrd" ] && args+=(-initrd "$initrd")
    else
        release_dir=$(dirname "$kernel_bin")
        esp="${STARRY_ESP:-$release_dir/starryos.esp}"
        vars="${STARRY_VARS:-$release_dir/starryos.vars.fd}"
        [ -d "$esp" ] || die "missing UEFI ESP dir: $esp (run cargo xtask starry build)"
        [ -f "$vars" ] || die "missing UEFI vars: $vars"
        [ -f "$ovmf_code" ] || die "missing OVMF: $ovmf_code"
        args+=(-drive "if=pflash,format=raw,unit=0,readonly=on,file=$ovmf_code")
        args+=(-drive "if=pflash,format=raw,unit=1,file=$vars")
        args+=(-drive "format=raw,file=fat:rw:$esp")
    fi
    ;;
linux)
    args+=(-kernel "$kernel_bin")
    [ -n "$initrd" ] && args+=(-initrd "$initrd")
    [ -n "$append" ] && args+=(-append "$append")
    ;;
*) die "unsupported --kernel: $kind" ;;
esac

echo "[run-qemu] log: $log" >&2
if [ "$dry_run" = 1 ]; then
    printf '%q ' "$qemu" "${args[@]}"
    printf '\n'
    exit 0
fi

mkdir -p "$(dirname "$log")"
if [ -n "$guest_cmd" ]; then
    (
        sleep "$wait_secs"
        printf '%s\n' "$guest_cmd"
        # Keep the shell fed long enough for the last command to flush.
        sleep 30
    ) | timeout -s KILL "$timeout_secs" "$qemu" "${args[@]}" 2>&1 | tee "$log"
else
    timeout -s KILL "$timeout_secs" "$qemu" "${args[@]}" 2>&1 | tee "$log"
fi
