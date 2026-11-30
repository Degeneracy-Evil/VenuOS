#!/bin/sh
# Only the official timed Cargo invocation is observed; other calls pass through.
set -eu
real_cargo=${VENUOS_REAL_CARGO:-/venuos-tools/real/cargo}
if [ "${VENUOS_COMPILE_PROFILE-}" = 1 ] && [ "${1-}" = xtask ] &&
   [ "${2-}" = arceos ] && [ "${3-}" = build ]; then
    unset VENUOS_COMPILE_PROFILE
    if [ -n "${VENUOS_WINDOW_SECONDS-}" ]; then
        exec /venuos-profile --observe --tree --phase compile \
            --window-start "${VENUOS_WINDOW_START:-0}" --window-seconds "$VENUOS_WINDOW_SECONDS" \
            -- "$real_cargo" "$@"
    fi
    exec /venuos-profile --observe --tree --phase compile -- "$real_cargo" "$@"
fi
exec "$real_cargo" "$@"
