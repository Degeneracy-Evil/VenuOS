#!/usr/bin/env bash
set -euo pipefail
d=$(dirname "$(realpath "$0")")
w=/home/chen/develop/worktrees/venuos-chen-sharedmm
test "$(git -C "$w" rev-parse HEAD)" = b3c9a40b855abe88208d8c6a442fa6628a5ea56b
cd "$w"
source /home/chen/develop/VenuOS/venuos/logs/chen-team-merge-20261203/env.sh
cfg=venuos/configs/build-riscv64-qemu-private-read-around-minshall.toml
cargo xtask starry build --config "$cfg"
out="$d/venuos"
mkdir -p "$out"
rel=target/riscv64gc-unknown-none-elf/release
cp "$rel"/starryos{,.axbt,.axks} "$out/"
rust-objcopy --strip-all -O binary "$out/starryos" "$out/starryos.bin"
python3 - "$w" "$out" <<'PY'
import sys,importlib
from pathlib import Path
k=Path(sys.argv[1]);sys.path.insert(0,str(k/'venuos/scripts'));b=importlib.import_module('buildstorm-baseline')
b.pack_symbol_archive(Path(sys.argv[2]));x=Path(sys.argv[2]);b.write_json(x/'frozen.json',{'source':'b3c9a40b855abe88208d8c6a442fa6628a5ea56b','config_sha256':b.sha256(k/'venuos/configs/build-riscv64-qemu-private-read-around-minshall.toml'),'assets':{p.name:b.sha256(p) for p in x.glob('starryos*')}})
PY
