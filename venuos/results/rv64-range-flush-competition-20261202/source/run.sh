#!/usr/bin/env bash
# Default operation is the six targeted trials and correctness, never a full buildstorm.
set -euo pipefail
d=$(dirname "$(realpath "$0")")
p=$(dirname "$(dirname "$d")")
mode=${1:-screen}
[[ $mode == screen || $mode == official ]]
exec 9>"$d/lock"
flock -n 9 || { echo "RV64 range-flush already running" >&2; exit 1; }
(cd "$d" && sha256sum -c inputs.sha256)
cd "$d/source"
test "$(git rev-parse HEAD)" = 5d2f5819f634a68df8f658a1ca77b293d1869251
git diff --binary HEAD | cmp "$d/source.patch" -
unset HTTP_PROXY HTTPS_PROXY ALL_PROXY http_proxy https_proxy all_proxy CARGO_HTTP_PROXY
export NO_PROXY='*' no_proxy='*' PYTHONDONTWRITEBYTECODE=1 CARGO_TERM_COLOR=never
export QEMU_BIN_DIR="$HOME/opt/qemu-10.0.2/bin" CARGO_TARGET_DIR="$d/source/target" TGOS_IMAGE_DOWNLOAD_DIR="$p/image-cache" CARGO_BUILD_JOBS=16
if [[ -f "$p/subsystems/host-tools/env.sh" ]]; then source "$p/subsystems/host-tools/env.sh"; fi
source venuos/env.sh
export PATH="$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin:$PATH"
cmp "$d/control.toml" venuos/configs/build-riscv64-qemu-mprotect-fresh-pte.toml
python3 "$d/matrix.py" preflight
for arm in control candidate; do
    if [[ ! -f "$d/$arm/manifest.json" ]]; then
        if [[ -d "$d/$arm" ]]; then mv "$d/$arm" "$d/$arm.partial.$(date +%s%N)"; fi
        cargo xtask starry build --config "$d/$arm.toml" > "$d/$arm-build.log" 2>&1
        rel=target/riscv64gc-unknown-none-elf/release
        rust-objcopy --strip-all -O binary "$rel/starryos" "$rel/starryos.bin"
        python3 "$d/matrix.py" freeze "$arm"
    fi
done
if [[ ! -e "$d/probe.img" ]]; then
    cc=$(command -v riscv64-linux-musl-gcc)
    "$cc" --version > "$d/guest-compiler.txt"
    opt=(-O2 -fno-pie -no-pie -static -pthread)
    "$cc" "${opt[@]}" -Wall -Wextra -Werror -Ivenuos/experiments/cpu-mm-probes "$d/guest.c" -o "$d/rv-range"
    "$cc" "${opt[@]}" test-suit/starryos/qemu/system/mm-transition-safety/src/main.c -o "$d/mm-transition"
    (cd "$d" && sha256sum rv-range mm-transition > guest.sha256)
    img=$(mktemp "$d/probe-XXXXXX.img")
    cp --reflink=auto --sparse=always -- "$HOME/sdcard-rv-pub.img" "$img"
    rc=0
    e2fsck -p "$img" > "$d/fsck.log" 2>&1 || rc=$?
    (( rc == 0 || rc == 1 ))
    for exe in rv-range mm-transition; do
        readelf -Wh "$d/$exe" > "$d/$exe.elf-header"
        grep -Eq 'Type:[[:space:]]+EXEC\b' "$d/$exe.elf-header"
        printf 'write %s /%s\nset_inode_field /%s mode 0100755\n' "$d/$exe" "$exe" "$exe" |
            debugfs -w -f - "$img" > "$d/inject-$exe.log" 2>&1
        debugfs -R "cat /$exe" "$img" 2>"$d/readback-$exe.log" | cmp "$d/$exe" -
    done
    mv "$img" "$d/probe.img"
fi
(cd "$d" && sha256sum -c guest.sha256)
python3 "$d/matrix.py" run
if [[ ! -e "$d/checks.done" ]]; then
    bash "$d/checks.sh"
    date -Is > "$d/checks.done"
fi
if [[ "$mode" == official ]]; then python3 "$d/matrix.py" official; else python3 "$d/matrix.py" run; fi
