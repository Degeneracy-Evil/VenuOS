#!/usr/bin/env bash
set -euo pipefail
d=$(dirname "$(realpath "$0")")
cd "$d/source"
checks="$d/checks"
mkdir -p "$checks"
if [[ ! -e "$checks/fmt.done" ]]; then
    cargo fmt > "$checks/fmt.log" 2>&1
    git diff --binary HEAD | cmp "$d/source.patch" -
    date -Is > "$checks/fmt.done"
fi
python3 - "$d/probe.img" "$checks/abi.toml" <<'PY'
from pathlib import Path
import json,sys
disk, config = sys.argv[1:]
args = ["-machine","virt","-cpu","rv64","-m","8G","-smp","8","-nographic","-bios","default","-drive",
        f"id=disk0,if=none,format=raw,file={disk}","-device","virtio-blk-device,drive=disk0,bus=virtio-mmio-bus.0",
        "-device","virtio-net-device,netdev=net","-netdev","user,id=net"]
cmd = '''mkdir -p /root && /mm-transition; rc=$?; printf '\\nRANGE_ABI_%s=%d\\n' EXIT "$rc"'''
Path(config).write_text("args = "+json.dumps(args)+"\nuefi = false\nto_bin = true\ntimeout = 500\n"+
    'shell_check_steps = [{ shell_prefix = "# ", shell_cmd = '+json.dumps(cmd)+', success_regex = ["(?m)^RANGE_ABI_EXIT=0\\\\s*$"] }]\n'+
    'fail_regex = ["(?im)^.*panicked at ", "(?m)^RANGE_ABI_EXIT=[1-9][0-9]*\\\\s*$", "(?m)^FAIL:"]\n')
PY
for arm in control candidate; do
    if [[ ! -e "$checks/abi-$arm.done" ]]; then
        log="$checks/abi-$arm.log"
        cargo xtask starry test qemu --build-config "$d/$arm.toml" --qemu-config "$checks/abi.toml" \
            --rootfs "$d/probe.img" --fixed-elf "$d/$arm/assets/rv64/starryos" > "$log" 2>&1
        for pat in 'PASS: shared mm protect/block/wake/yield transition' 'PASS: private COW protect/discard/unmap thp_disabled=1' 'ALL TESTS PASSED' 'RANGE_ABI_EXIT=0'; do
            rg -qF "$pat" "$log"
        done
        date -Is > "$checks/abi-$arm.done"
    fi
done
if [[ ! -e "$checks/ktest.done" ]]; then
    log="$checks/ktest.log"
    cargo xtask ktest qemu -p starry-kernel --test axtest_kernel --features venuos-rv64-qemu-tcg-range-flush \
        --profile release --arch riscv64 --config "$d/candidate.toml" > "$log" 2>&1
    for fn in mprotect_unpublished_commit_restores_pte_and_vma private_cache_reads_fork_cow_and_truncate_retire_cache_owners; do
        rg -q "AXTEST_CASE status=pass module=\S+ name=${fn}\s*$" "$log"
    done
    rg -q 'AXTEST_SUMMARY pass=[1-9][0-9]* fail=0\b' "$log"
    rg -qF 'AXTEST_SUITE_OK' "$log"
    date -Is > "$checks/ktest.done"
fi
if [[ ! -e "$checks/paging.done" ]]; then
    # ArceOS case selection reads the build TOML beside the case; this isolated
    # checkout keeps that experiment override out of the kernel source patch.
    tree="$d/paging-source"
    if [[ ! -d "$tree/.git" ]]; then git clone -q --no-checkout --shared . "$tree"; fi
    if [[ ! -e "$checks/paging-config.done" ]]; then
        git -C "$tree" checkout -q --detach 5d2f5819f634a68df8f658a1ca77b293d1869251
        if ! git -C "$tree" apply --reverse --check "$d/source.patch" 2>/dev/null; then
            git -C "$tree" apply "$d/source.patch"
        fi
        cfg=test-suit/arceos/cpu/paging/build-riscv64gc-unknown-none-elf.toml
        git -C "$tree" show "HEAD:$cfg" | sed 's/^features = \["ax-std"\]/features = ["ax-std", "ax-cpu\/riscv-qemu-tcg-range-flush"]/' > "$tree/$cfg"
        rg -F 'ax-cpu/riscv-qemu-tcg-range-flush' "$tree/$cfg" > "$checks/paging-config.log"
        date -Is > "$checks/paging-config.done"
    fi
    (cd "$tree" && cargo xtask arceos test qemu --arch riscv64 --test-group cpu --test-case paging) > "$checks/paging.log" 2>&1
    rg -qF 'CPU_PAGING_OK' "$checks/paging.log"
    date -Is > "$checks/paging.done"
fi
if [[ ! -e "$checks/clippy.done" ]]; then
    cargo xtask clippy --package ax-cpu --package starry-kernel > "$checks/clippy.log" 2>&1
    date -Is > "$checks/clippy.done"
fi
git diff --binary HEAD | cmp "$d/source.patch" -
venuos/scripts/check-seams.sh > "$checks/seams.log"
