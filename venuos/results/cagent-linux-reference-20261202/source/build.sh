#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
linux=${LINUX_SOURCE:-$here/../linux-control/linux-6.12.116}
cross=${CROSS_COMPILE:-$HOME/opt/loongarch64-linux-musl-cross/bin/loongarch64-linux-musl-}
args=(-C "$linux" "O=$here/build" ARCH=loongarch "CROSS_COMPILE=$cross")
KCONFIG_ALLCONFIG="$here/la64.fragment" make "${args[@]}" allnoconfig
python3 - "$here" <<'PY'
from pathlib import Path
import sys
root=Path(sys.argv[1])
actual=set((root/"build/.config").read_text().splitlines())
missing=[value for value in (root/"la64.fragment").read_text().splitlines() if value not in actual]
if missing: raise SystemExit("Unresolved config: "+", ".join(missing))
PY
if [[ ${1:-build} == build ]]; then
    archive=${LINUX_TARBALL:-${linux}.tar.xz}
    printf '%s  %s\n' cb3ed3dfdd47e6ade49dc933db334fd86e24cadee920da612c262b0e9b6a511b "$archive" | sha256sum -c -
    "${cross}gcc" --version | head -1 > "$here/compiler.txt"
    "${cross}ld" --version | head -1 >> "$here/compiler.txt"
    make "${args[@]}" -j"${JOBS:-12}" vmlinux.elf vmlinux.efi
    (cd "$here/build"; sha256sum .config arch/loongarch/boot/{vmlinux.elf,vmlinux.efi}) > "$here/build.sha256"
fi
