#!/bin/sh
# Run as ltp_testcode.sh on a disposable guest with /proc and BusyBox.
exec /bin/busybox ash -eu <<'PROBE'
cached_kb() {
    awk '/^Cached:/ {print $2}' /proc/meminfo
}
dir=/tmp/tmpfs-lifetime
mkdir -p "$dir"
mount -t tmpfs none "$dir"
echo pinned > "$dir/data"
exec 9< "$dir/data"
umount -l "$dir"
[ ! -e "$dir/data" ]
read -r value <&9
[ "$value" = pinned ]
exec 9<&-
echo "PASS open file survived lazy unmount"

before=$(cached_kb)
for n in 1 2 3 4; do
    mount -t tmpfs none "$dir"
    mkdir "$dir/sub"
    dd if=/dev/zero of="$dir/sub/data" bs=64k count=256 2>/dev/null
    ln "$dir/sub/data" "$dir/alias"
    mv "$dir/sub" "$dir/moved"
    [ "$(wc -c < "$dir/alias")" = 16777216 ]
    during=$(cached_kb)
    umount "$dir"
    after=$(cached_kb)
    echo "tmpfs round $n cached KiB $before $during $after"
    [ "$during" -ge "$((before + 15360))" ]
done
rmdir "$dir"
# Allow incidental metadata and executable cache growth.
[ "$after" -lt "$((before + 4096))" ]
echo "PASS unmounted tmpfs pages released"
PROBE
