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
read -r origin _ < /proc/uptime
(
    sleeper=
    trap '[ -z "$sleeper" ] || kill "$sleeper" 2>/dev/null || :; exit 1' HUP INT TERM
    if [ "$VENUOS_FAULT_START" -gt 0 ]; then
        sleep "$VENUOS_FAULT_START" &
        sleeper=$!
        wait "$sleeper"
        sleeper=
    fi
    printf '%s\n' "$VENUOS_FAULT_SECONDS" > "$control"
    printf 'VENUOS_FAULT_STARTED %s\n' "$origin"
) &
observer=$!
trap 'kill "$observer" 2>/dev/null || :' EXIT
trap 'exit 1' HUP INT TERM

if [ "${VENUOS_FAULT_SMOKE-}" = 1 ]; then
    for index in 1 2 3 4; do
        "$real_cargo" --version
    done
    sleep "$VENUOS_FAULT_SECONDS"
else
    "$real_cargo" "$@"
fi

# Early workload completion cannot leave a delayed observer or publish a report.
if kill -0 "$observer" 2>/dev/null; then
    exit 1
fi
wait "$observer"
trap - EXIT
printf 'VENUOS_FAULT_REPORT_BEGIN\n'
cat "$report"
printf 'VENUOS_FAULT_REPORT_END\n'
