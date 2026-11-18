#!/bin/sh
# Only the official timed Cargo invocation is observed; other calls pass through.
set -eu
real_cargo=${VENUOS_REAL_CARGO:-/venuos-tools/real/cargo}
if [ "${VENUOS_COMPILE_PROFILE-}" = 1 ] && [ "${1-}" = xtask ] &&
   [ "${2-}" = arceos ] && [ "${3-}" = build ]; then
    unset VENUOS_COMPILE_PROFILE
    exec /venuos-profile --observe --tree --phase compile -- "$real_cargo" "$@"
fi
exec "$real_cargo" "$@"
