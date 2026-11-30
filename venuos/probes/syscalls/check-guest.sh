#!/bin/sh
# Run in the guest through the project's external Starry QEMU test entry.
set -eu
probe=/usr/bin/venuos-profile
on_exit() {
    code=$?
    trap - EXIT
    if [ "$code" -ne 0 ]; then
        grep -hE '^Error:|^VENUOS_OBSERVATION_META ' /tmp/observe-*.log 2>/dev/null || true
        echo 'Error: probe-check-failed'
    fi
    exit "$code"
}
trap on_exit EXIT
observation() {
    name=$1
    shift
    "$@" >"/tmp/observe-$name.log" 2>&1
    grep '^VENUOS_OBSERVATION_META ' "/tmp/observe-$name.log"
    grep '^VENUOS_OBSERVATION_PASS' "/tmp/observe-$name.log"
    grep '^VENUOS_PROFILE_PASS' "/tmp/observe-$name.log"
}
"$probe"
"$probe" --latency --sample-every 1
observation selftest "$probe" --observe --sample-every 1 --phase selftest
observation tree "$probe" --observe --tree --sample-every 1 --phase tree -- \
    /bin/sh -c '/bin/echo VENUOS_TREE_OK; sleep 1'
# Kill a live owner after its child has exec'd (closing CLOEXEC observer FDs).
# The following observation must open the native stream successfully.
"$probe" --observe --tree -- /bin/sh -c 'echo VENUOS_STREAM_CHILD_READY; sleep 1' \
    >/tmp/observe-killed.log 2>&1 &
owner=$!
for attempt in $(seq 1 100); do
    if grep -q '^VENUOS_STREAM_CHILD_READY' /tmp/observe-killed.log; then break; fi
    sleep 0.02
done
grep -q '^VENUOS_STREAM_CHILD_READY' /tmp/observe-killed.log
kill -KILL "$owner"
if wait "$owner"; then echo 'Error: killed owner succeeded'; exit 1; fi
observation compile env VENUOS_REAL_CARGO=/bin/echo VENUOS_COMPILE_PROFILE=1 \
    /usr/bin/venuos-cargo xtask arceos build --package tree-check
grep -q '^VENUOS_OBSERVATION_META .*"phase":"compile"' /tmp/observe-compile.log
grep -qx 'xtask arceos build --package tree-check' /tmp/observe-compile.log
observation window "$probe" --observe --tree --sample-every 1 --phase delayed \
    --window-start 1 --window-seconds 1 -- /bin/sh -c \
    'for i in $(seq 1 100); do echo work >/dev/null; sleep 0.03; done; echo VENUOS_AFTER_WINDOW'
grep -q '^VENUOS_WINDOW_BEGIN ' /tmp/observe-window.log
grep -q '^VENUOS_WINDOW_END ' /tmp/observe-window.log
grep -q '^VENUOS_AFTER_WINDOW' /tmp/observe-window.log
awk '/^VENUOS_WINDOW_END / { ended=1 } /^VENUOS_AFTER_WINDOW/ { if (!ended) exit 1; seen=1 } END { if (!seen) exit 1 }' /tmp/observe-window.log
if "$probe" --observe --window-start 10 --window-seconds 1 -- /bin/true >/tmp/window-early.log 2>&1; then
    echo 'Error: missing window was accepted'; exit 1
fi
grep -q 'workload ended before observation window' /tmp/window-early.log
forwarded=$(VENUOS_REAL_CARGO=/bin/echo VENUOS_COMPILE_PROFILE=1 \
    /usr/bin/venuos-cargo build VENUOS_CARGO_FORWARD_OK)
[ "$forwarded" = 'build VENUOS_CARGO_FORWARD_OK' ]
"$probe" -- /bin/echo VENUOS_WORKLOAD_OK
if "$probe" -- /bin/false >/tmp/venuos-profile-failure.log 2>&1; then
    echo 'Error: failing workload was accepted'
    exit 1
fi
grep -q 'workload failed' /tmp/venuos-profile-failure.log
printf 'VENUOS_PROBE_CHECK_%s\n' PASS
