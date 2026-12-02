#!/usr/bin/env bash
# bash reproduce.sh FRESH_OUTPUT [REPO] [screen|official]
set -euo pipefail
[[ $# -ge 1 && $# -le 3 ]]
here=$(dirname "$(realpath "$0")")
out=$(realpath -m "$1")
repo=$(git -C "${2:-.}" rev-parse --show-toplevel)
mode=${3:-screen}
[[ $mode == screen || $mode == official ]]
if [[ -e "$out" && ! -f "$out/.rv-range-reproduction" ]]; then
    echo "Choose a new output directory." >&2; exit 1
fi
mkdir -p "$out"
touch "$out/.rv-range-reproduction"
d="$out/subsystems/rv64-range-flush"
mkdir -p "$d" "$out/frozen" "$out/image-cache"
for f in run.sh checks.sh matrix.py guest.c control.toml candidate.toml design.txt; do
    if [[ -e "$d/$f" ]]; then cmp "$here/source/$f" "$d/$f"; else cp "$here/source/$f" "$d/$f"; fi
done
if [[ -f "$d/source.patch" ]]; then
    gzip -dc "$here/source/source.patch.gz" | cmp - "$d/source.patch"
else
    gzip -dc "$here/source/source.patch.gz" > "$d/source.patch"
fi
python3 - "$here/source/bounds.json" "$d/bounds.json" "$out/frozen/manifest.json" <<'PY'
import json,sys
from pathlib import Path
src,dest,ref=map(Path,sys.argv[1:])
b=json.loads(src.read_text()); q=Path.home()/'opt/qemu-10.0.2'
b['bios']['path']=str(q/'share/qemu/opensbi-riscv64-generic-fw_dynamic.bin')
dest.write_text(json.dumps(b,indent=2)+'\n')
a=dict(b['official_assets'],qemu=str(q/'bin/qemu-system-riscv64'),image=str(Path.home()/'sdcard-rv-pub.img'))
ref.write_text(json.dumps({'assets':{'rv64':a}},indent=2)+'\n')
PY
sha=5d2f5819f634a68df8f658a1ca77b293d1869251
if [[ ! -d "$d/source/.git" ]]; then git clone --shared --no-checkout "$repo" "$d/source"; fi
if [[ ! -e "$d/patch.ready" ]]; then
    git -C "$d/source" checkout --detach "$sha"
    if ! git -C "$d/source" apply --reverse --check "$d/source.patch" 2>/dev/null; then git -C "$d/source" apply "$d/source.patch"; fi
    git -C "$d/source" diff --binary HEAD | cmp "$d/source.patch" -
    touch "$d/patch.ready"
fi
(cd "$d" && sha256sum run.sh checks.sh matrix.py guest.c source.patch control.toml candidate.toml bounds.json design.txt > inputs.sha256)
bash "$d/run.sh" "$mode"
python3 "$here/collect.py" "$d" "$out/archive"
