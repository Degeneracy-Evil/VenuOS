#!/bin/sh
# The prepared competition image's Cargo shim calls this via VENUOS_REAL_CARGO.
set -eu
unset VENUOS_REAL_CARGO
real_cargo=/venuos-tools/real/cargo
if [ "${1-}" != xtask ] || [ "${2-}" != arceos ] || [ "${3-}" != build ]; then
    exec "$real_cargo" "$@"
fi

control=/sys/kernel/debug/tracing/fault_metrics_window
report=/sys/kernel/debug/tracing/fault_metrics_report
snapshot=$(mktemp /tmp/venuos-fault-report.XXXXXX)
read -r origin _ < /proc/uptime
(
    sleeper=
    trap '[ -z "$sleeper" ] || kill "$sleeper" 2>/dev/null || :; exit 1' HUP INT TERM
    delay() {
        sleep "$1" &
        sleeper=$!
        wait "$sleeper"
        sleeper=
    }
    trigger=${VENUOS_FAULT_TRIGGER_CRATE:-}
    if [ -n "$trigger" ]; then
        progress=/work/buildstorm.build.out
        until [ -f "$progress" ] && grep -qF "   Compiling $trigger v" "$progress"; do
            delay 1
        done
        read -r detected _ < /proc/uptime
        printf 'VENUOS_FAULT_TRIGGER %s %s\n' "$trigger" "$detected"
    elif [ "$VENUOS_FAULT_START" -gt 0 ]; then
        delay "$VENUOS_FAULT_START"
    fi
    if [ "${VENUOS_PI_INODE:-0}" -gt 0 ]; then
        printf '%s %s %s\n' "$VENUOS_FAULT_SECONDS" "$VENUOS_PI_DEVICE" "$VENUOS_PI_INODE" > "$control"
    else
        printf '%s\n' "$VENUOS_FAULT_SECONDS" > "$control"
    fi
    delay "$VENUOS_FAULT_SECONDS"
    cat "$report" > "$snapshot"
    printf 'VENUOS_FAULT_STARTED %s\n' "$origin"
) &
observer=$!
cleanup() {
    kill "$observer" 2>/dev/null || :
    wait "$observer" 2>/dev/null || :
    rm -f "$snapshot"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

if [ "${VENUOS_FAULT_SMOKE-}" = 1 ]; then
    if [ "${VENUOS_PI_INODE:-0}" -gt 0 ]; then
        pids=
        for index in 1 2 3 4 5 6 7 8 9 10 11 12; do
            /root/.cargo/bin/rustc --version &
            pids="$pids $!"
        done
        for pid in $pids; do
            wait "$pid"
        done
    else
        for index in 1 2 3 4; do
            "$real_cargo" --version
        done
    fi
    sleep "$((VENUOS_FAULT_START + VENUOS_FAULT_SECONDS + 1))"
else
    "$real_cargo" "$@"
fi

# Early workload completion cannot leave a delayed observer or publish a report.
if kill -0 "$observer" 2>/dev/null; then
    exit 1
fi
wait "$observer"
printf 'VENUOS_FAULT_ROOT_DEVICE %s\n' "$(stat -c %d /)"
printf 'VENUOS_FAULT_REPORT_BEGIN\n'
cat "$snapshot"
printf 'VENUOS_FAULT_REPORT_END\n'
