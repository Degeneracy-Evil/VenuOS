#!/usr/bin/env bash
set -euo pipefail
archive=$(dirname "$(dirname "$(realpath "$0")")")
kind=${1:?choose inode8, inode-open8, inode-shapes or inode-diag}
shared8=${2:?supply the restored shared-mm-20261203 cells8/disk.img}
output=${3:?choose new private output directory}
case "$kind" in
 inode8) steps=(inode8) ;;
 inode-open8) steps=(inode8 inode-open8) ;;
 inode-shapes|inode-diag) steps=(inode8 inode-open8 "$kind") ;;
 *) exit 2 ;;
esac
mkdir "$output"
input=$(realpath "$shared8")
for fixture in "${steps[@]}"; do
 dest="$output/$fixture.img"
 python3 "$archive/replay/image_delta.py" restore "$input" "$dest" "$archive/inputs/$fixture.delta" "$archive/inputs/$fixture.json"
 input="$dest"
done
cp --reflink=auto --sparse=always "$input" "$output/guest-private.img"
