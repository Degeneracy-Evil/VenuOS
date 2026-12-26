#!/bin/sh
# Run as ltp_testcode.sh on a disposable guest with the real supervisor.
exec /bin/busybox ash -eu <<'PROBE'
[ -x /tmp/ltp-runner ]
[ "$(cat /proc/sys/vm/min_free_kbytes)" -gt 0 ]
root=/tmp/cgroup_unified
parent=$root/ltp
mkdir -p "$root"
mount -t cgroup2 none "$root"
[ ! -d "$parent" ]
mkdir -p "$parent/drain" "$parent/test-999999"
echo +memory > "$root/cgroup.subtree_control"
echo +memory > "$parent/cgroup.subtree_control"

# The main process leaves several empty descendants on a normal failure.
rc=0
/tmp/ltp-runner /bin/busybox ash -c '
    d=/tmp/cgroup_unified/ltp/test-$$
    mkdir -p "$d/a/b/c" "$d/f" || exit 70
    echo +memory > "$d/cgroup.subtree_control" || exit 71
    echo "$d" > /tmp/cg-probe-dir
    exit 2
' || rc=$?
[ "$rc" = 2 ]
mount -t cgroup2 none "$root"
[ ! -d "$(cat /tmp/cg-probe-dir)" ]
[ -d "$parent/test-999999" ]
[ -d "$parent/drain" ]
rmdir "$parent/test-999999"

# A worker owns the group. Its parent reaps it on TERM before cleanup.
/bin/busybox sleep 90 &
outsider=$!
rc=0
/tmp/ltp-runner /bin/busybox ash -c '
    /bin/busybox sh -c '\''
        d=/tmp/cgroup_unified/ltp/test-$$
        mkdir -p "$d/test" || exit 72
        echo "$d" > /tmp/cg-probe-dir
        exec /bin/busybox sleep 30
    '\'' &
    worker=$!
    # Also leave a live orphan in this session for the supervisor.
    /bin/busybox sleep 30 &
    echo $! > /tmp/cg-probe-orphan
    trap "kill -9 $worker; wait $worker; exit 42" TERM
    wait "$worker"
' || rc=$?
[ "$rc" = 42 ]
[ ! -d "/proc/$(cat /tmp/cg-probe-orphan)" ]
kill -0 "$outsider"
kill "$outsider"
wait "$outsider" || true
mount -t cgroup2 none "$root"
[ ! -d "$parent" ]
echo -memory > "$root/cgroup.subtree_control"
umount "$root"
echo "PASS cgroup cleanup"
PROBE
