#!/usr/bin/env bash
set -euo pipefail
a=$(cd "$(dirname "$0")" && pwd);d=$(dirname "$a");img="$a/template.img"
test ! -e "$img";cp --reflink=auto --sparse=always "$d/inode-open8/template.img" "$img"
python3 "$a/image.py"
cp --reflink=auto --sparse=always "$img" "$a/node1.img"
test "$(stat -c '%d:%i' "$img")" != "$(stat -c '%d:%i' "$a/node1.img")"
python3 "$d/inode-evidence/replay/image_delta.py" freeze "$d/inode-open8/template.img" "$img" "$a/delta.bin" "$a/delta.json"
python3 "$d/inode-evidence/replay/image_delta.py" verify "$d/inode-open8/template.img" "$img" "$a/delta.bin" "$a/delta.json" > "$a/verified.log"
