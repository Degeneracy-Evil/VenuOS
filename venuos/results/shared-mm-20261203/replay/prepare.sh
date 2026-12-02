#!/usr/bin/env bash
# Restore a benchmark image from an independently supplied original contest image.
set -euo pipefail
archived=$(dirname "$(dirname "$(realpath "$0")")")
mode=${1:?choose 8 or 12}
original=${2:?provide the original competition RV64 EXT4 image}
: "${SHARED_MM_DATA:?set to a new private directory}"
case "$mode" in
    8) stem=cells8 ;;
    12) stem=primary12 ;;
    *) exit 2 ;;
esac
mkdir -p "$SHARED_MM_DATA"
python3 "$archived/replay/disk_delta.py" restore "$original" "$SHARED_MM_DATA/disk.img" "$archived/inputs/$stem.delta" "$archived/inputs/$stem.json"
cp "$archived/inputs/$mode-image.json" "$SHARED_MM_DATA/image.json"
test ! -e "$SHARED_MM_DATA/node1.img"
cp --reflink=auto --sparse=always "$SHARED_MM_DATA/disk.img" "$SHARED_MM_DATA/node1.img"
