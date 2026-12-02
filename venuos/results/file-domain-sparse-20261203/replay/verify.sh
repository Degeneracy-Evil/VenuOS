#!/usr/bin/env bash
# Run from a private worktree containing the exact sparse64 source patch.
set -euo pipefail
s=$(cd "$(dirname "$0")" && pwd); d=$(dirname "$s"); repo=$(cd "$d/../../.." && pwd)
w=$(pwd)
git diff > "$s/verify-input.patch"; cmp "$s/verify-input.patch" "$s/source.patch"
source "$repo/venuos/logs/chen-team-merge-20261203/env.sh"
configdir="$repo/venuos/logs/team-merge-20261203/mm"
src=os/StarryOS/kernel/src/mm/aspace/backend/file.rs
if [[ ! -s "$s/green-file.rs" ]]; then cp "$src" "$s/green-file.rs"; fi
cmp "$src" "$s/green-file.rs"
restore(){ cp "$s/green-file.rs" "$src"; }
if [[ "${1-}" == green-rv && ! -s "$d/inode-sparse-product/assessment.json" ]]; then
  bash "$d/inode-sparse-product/run.sh"
fi
case "${1:?choose red-rv, green-rv, green-la or clippy}" in
  clippy) cargo xtask clippy --package starry-kernel > "$s/clippy.log" 2>&1 ;;
  red-rv|green-rv|green-la)
    tag="$1"; arch=riscv64; [[ "$tag" == green-la ]] && arch=loongarch64
    cache="$w/target/axbuild/rootfs/rootfs-$arch-alpine.img"
    test -s "$cache"
    mkdir -p "$s/validation"
    log="$s/validation/$tag.log"; [[ ! -e "$log" ]]
    if [[ "$tag" == red-rv ]]; then
      trap restore EXIT
      python3 - "$src" <<'PY'
import sys
from pathlib import Path
p=Path(sys.argv[1]);s=p.read_text()
before='Err(_) => cell.get().map(Box::as_ref).ok_or(StarryError::NoMemory),'
assert s.count(before)==1
p.write_text(s.replace(before,'Err(_) => Err(StarryError::NoMemory),'))
PY
    fi
    rc=0
    cargo xtask ktest qemu -p starry-kernel --test axtest_kernel --profile release --arch "$arch" --config "venuos/configs/build-$arch-qemu-private-read-around-minshall.toml" --qemu-config "$configdir/ktest-$arch.toml" > "$log" 2>&1 || rc=$?
    python3 - "$log" "$tag" "$rc" <<'PY'
import re,sys
from pathlib import Path
s=Path(sys.argv[1]).read_text();red=sys.argv[2]=='red-rv';rc=int(sys.argv[3])
name='sparse_file_shard_retries_oom_and_retains_concurrent_publication'
cases=[l for l in s.splitlines() if 'AXTEST_CASE' in l and name in l]
if red:
 assert rc and (any('fail' in l.lower() for l in cases) or (name in s and 'allocation failure after competing publication must reuse the existing group' in s and re.search(r"panicked|panic",s,re.I))), (rc,cases)
else:
 assert not rc and any('pass' in l.lower() for l in cases) and re.search(r'AXTEST_SUMMARY pass=\d+ fail=0 skip=0 total=\d+',s) and '[axtest] all QEMU execution units passed' in s,(rc,cases)
PY
    ;;
  *) exit 2 ;;
esac
