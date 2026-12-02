#!/usr/bin/env bash
# Heavy stages are run only by the serial experiment queue.
set -euo pipefail
d=$(dirname "$(realpath "$0")")
p=$(dirname "$(dirname "$d")")
repo=${VENUOS_EXPERIMENT_REPO:-$(git -C "$d" rev-parse --show-toplevel)}
sha=5d2f5819f634a68df8f658a1ca77b293d1869251
exec 9>"$d/lock"
flock -n 9 || { echo "LA mprotect campaign already running" >&2; exit 1; }
cd "$d"
sha256sum -c inputs.sha256
if [[ ! -e source/.git ]]; then
    git clone -q --shared --no-checkout "$repo" source
fi
if [[ ! -e checkout.done ]]; then
    git -C source checkout -q --detach "$sha"
    date -Is > checkout.done
fi
cd source
test "$(git rev-parse HEAD)" = "$sha"
git diff --quiet HEAD
export PYTHONDONTWRITEBYTECODE=1 QEMU_BIN_DIR="$HOME/opt/qemu-10.0.2/bin" CARGO_TARGET_DIR="$d/source/target" TGOS_IMAGE_DOWNLOAD_DIR="$p/image-cache" CARGO_BUILD_JOBS=16
unset HTTP_PROXY HTTPS_PROXY ALL_PROXY http_proxy https_proxy all_proxy CARGO_HTTP_PROXY
export NO_PROXY='*' no_proxy='*'
source venuos/env.sh
export PATH="$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin:$PATH"
cmp "$d/control.toml" venuos/configs/build-loongarch64-qemu-heap-prefault.toml
python3 "$d/matrix.py" preflight
for arm in control candidate; do
    if [[ ! -f "$d/$arm/manifest.json" ]]; then
        if [[ -d "$d/$arm" ]]; then mv "$d/$arm" "$d/$arm.partial.$(date +%s%N)"; fi
        cargo xtask starry build --config "$d/$arm.toml" > "$d/$arm-build.log" 2>&1
        rel=target/loongarch64-unknown-none-softfloat/release
        rust-objcopy --strip-all -O binary "$rel/starryos" "$rel/starryos.bin"
        test "$(head -c 2 "$rel/starryos.bin")" = MZ
        cp "$p/frozen/assets/la64/vars-template.fd" "$rel/starryos.vars.fd"
        python3 "$d/matrix.py" freeze "$arm"
    fi
done
if [[ ! -e "$d/probe.img" ]]; then
    cc=$(command -v loongarch64-linux-musl-gcc)
    "$cc" --version > "$d/guest-compiler.txt"
    "$cc" -O2 -Wall -Wextra -Werror -fno-pie -no-pie -static -pthread -Ivenuos/experiments/cpu-mm-probes "$d/guest.c" -o "$d/mprotect-probe"
    readelf -Wh "$d/mprotect-probe" > "$d/guest-elf.txt"
    grep -Eq 'Type:[[:space:]]+EXEC\b' "$d/guest-elf.txt"
    img=$(mktemp "$d/probe-XXXXXX.img")
    cp --reflink=auto --sparse=always -- "$HOME/sdcard-la-pub.img" "$img"
    rc=0
    e2fsck -p "$img" > "$d/probe-fsck.log" 2>&1 || rc=$?
    ((rc == 0 || rc == 1))
    printf 'write %s /mprotect-probe\nset_inode_field /mprotect-probe mode 0100755\n' "$d/mprotect-probe" | debugfs -w -f - "$img" > "$d/inject.log" 2>&1
    debugfs -R 'cat /mprotect-probe' "$img" 2>"$d/readback.log" | cmp "$d/mprotect-probe" -
    (cd "$d" && sha256sum mprotect-probe > guest.sha256)
    mv "$img" "$d/probe.img"
fi
(cd "$d" && sha256sum -c guest.sha256)
git diff --quiet HEAD
python3 "$d/matrix.py" run
