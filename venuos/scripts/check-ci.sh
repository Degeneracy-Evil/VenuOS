#!/usr/bin/env bash
# Cheap checks also run for documentation-only changes.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
bash venuos/scripts/check-seams.sh
while IFS= read -r -d '' script; do
    bash -n "$script"
done < <(find venuos -name '*.sh' -not -path 'venuos/logs/*' -print0)
python3 - <<'PY'
import pathlib
import tomllib

for path in pathlib.Path('venuos/configs').rglob('*.toml'):
    with path.open('rb') as source:
        tomllib.load(source)
    print(f'TOML ok: {path}')
PY
python3 -m unittest discover -s venuos/scripts -p 'test_qemu_pinning.py'
