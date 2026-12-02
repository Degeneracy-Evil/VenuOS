#!/usr/bin/env bash
# Usage: bash build.sh configure|build. JOBS and CROSS_COMPILE may be supplied.
set -euo pipefail
cd -- "$(dirname -- "$0")"
ctl=$PWD
version=6.12.116
archive=linux-$version.tar.xz
digest=cb3ed3dfdd47e6ade49dc933db334fd86e24cadee920da612c262b0e9b6a511b
mode=${1:-build}
case $mode in configure|build) ;; *) echo 'Usage: build.sh configure|build' >&2; exit 2;; esac
if [[ ! -f $archive ]]; then
    curl -fL --retry 3 -o "$archive.part" "https://cdn.kernel.org/pub/linux/kernel/v6.x/$archive"
    mv -- "$archive.part" "$archive"
fi
if [[ ! -f .source-$digest ]]; then
    printf '%s  %s\n' "$digest" "$archive" | sha256sum -c -
    python3 - "$archive" <<'PY'
import sys, tarfile
with tarfile.open(sys.argv[1], "r|xz") as archive:
    archive.extractall(".")
PY
    touch ".source-$digest"
fi
cross=${CROSS_COMPILE:-$HOME/opt/riscv64-linux-musl-cross/bin/riscv64-linux-musl-}
command -v "${cross}gcc" >/dev/null
mkdir -p build
args=(-C "$ctl/linux-$version" "O=$ctl/build" ARCH=riscv "CROSS_COMPILE=$cross")
KCONFIG_ALLCONFIG="$ctl/rv64.fragment" make "${args[@]}" allnoconfig
while IFS= read -r setting; do
    grep -Fxq -- "$setting" build/.config || { echo "unresolved kernel setting: $setting" >&2; exit 1; }
done < rv64.fragment
if [[ $mode == build ]]; then
    make "${args[@]}" -j"${JOBS:-12}" Image 2>&1 | tee build.log
    sha256sum build/.config build/arch/riscv/boot/Image > build.sha256
fi
