#!/usr/bin/env bash
set -euo pipefail
p=$(cd "$(dirname "$0")" && pwd);d=$(dirname "$p")
if [[ ! -s "$p/disjoint.comparison" ]]; then
 python3 "$d/inode-candidates/run.py" --out "$p/disjoint" --control "$d/venuos" --candidate "$d/inode-sparse/kernel" > "$p/disjoint.log" 2>&1
 python3 "$d/inode-candidates/summarize.py" "$p/disjoint" > "$p/disjoint.comparison"
fi
if [[ ! -s "$p/overlap.comparison" ]]; then
 test -s "$d/inode-overlap/verified.log"
 python3 "$d/inode-overlap/run.py" --out "$p/overlap" --control "$d/venuos" --candidate "$d/inode-sparse/kernel" > "$p/overlap.log" 2>&1
 python3 "$d/inode-candidates/summarize.py" "$p/overlap" > "$p/overlap.comparison"
fi
python3 "$p/cargo.py" > "$p/cargo.log" 2>&1
python3 "$p/assess.py" > "$p/assessment.log"
