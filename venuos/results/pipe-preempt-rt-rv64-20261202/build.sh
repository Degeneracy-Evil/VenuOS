#!/usr/bin/env bash
# Usage: build.sh path/to/linux-6.12.116.tar.xz new-output
set -euo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd)
archive=$(realpath -e "$1")
out=$(realpath -m "$2")
mkdir "$out"
release=cb3ed3dfdd47e6ade49dc933db334fd86e24cadee920da612c262b0e9b6a511b
printf '%s  %s\n' "$release" "$archive" | sha256sum -c -
python3 - "$archive" "$out" <<'PY'
import sys
import tarfile
with tarfile.open(sys.argv[1], mode="r|xz") as archive:
    archive.extractall(sys.argv[2], filter="data")
PY
mkdir "$out/build"
gzip -dc "$here/rt.config.gz" > "$out/build/.config"
printf '%s  %s\n' 83ad0d4bd3b6c385f6f609717cf75166e05919599a2629192227b177d13f965f "$out/build/.config" | sha256sum -c -
cross=${CROSS_COMPILE:-"$HOME/opt/riscv64-linux-musl-cross/bin/riscv64-linux-musl-"}
export KBUILD_BUILD_USER=rv64 KBUILD_BUILD_HOST=linux-rt-control KBUILD_BUILD_VERSION=1 KBUILD_BUILD_TIMESTAMP='Wed Dec 02 03:47:24 UTC 2026'
make -C "$out/linux-6.12.116" O="$out/build" ARCH=riscv "CROSS_COMPILE=$cross" -j"${JOBS:-12}" Image
sha256sum "$out/build/.config" "$out/build/arch/riscv/boot/Image"
