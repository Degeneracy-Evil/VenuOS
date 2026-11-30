# Venuos host environment.
#
# Usage (from the repository root):
#   . venuos/env.sh
#
# It only exports variables for the current shell; it never modifies system
# packages, apt state, or ~/.bashrc.

_venuos_repo_root=$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")/.." && pwd)

# Cross C toolchains used by build scripts that call `${arch}-linux-musl-gcc`
# (for example lwprintf-rs, test-suit CMake cases, and app prebuild hooks).
_venuos_musl_path=""
for _venuos_arch in riscv64 loongarch64 aarch64 x86_64; do
    if [ -d "$HOME/opt/${_venuos_arch}-linux-musl-cross/bin" ]; then
        _venuos_musl_path="$HOME/opt/${_venuos_arch}-linux-musl-cross/bin:$_venuos_musl_path"
    fi
done
if [ -n "$_venuos_musl_path" ]; then
    case ":$PATH:" in
    *":$_venuos_musl_path"*) ;;
    *) PATH="$_venuos_musl_path$PATH" ;;
    esac
fi

# `cargo xtask` links libudev through ostool. Prefer the system development
# package; fall back to the local shim when only libudev.so.1 is installed.
if ! pkg-config --exists libudev 2>/dev/null &&
    [ -f "$HOME/.local/libudev-shim/lib/pkgconfig/libudev.pc" ]; then
    PKG_CONFIG_PATH="$HOME/.local/libudev-shim/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
    LIBRARY_PATH="$HOME/.local/libudev-shim/lib${LIBRARY_PATH:+:$LIBRARY_PATH}"
    export PKG_CONFIG_PATH LIBRARY_PATH
fi

# Match axbuild's default image cache so pre-seeded rootfs archives are reused.
TGOS_IMAGE_DOWNLOAD_DIR="${TGOS_IMAGE_DOWNLOAD_DIR:-/tmp/tgosimages}"
export TGOS_IMAGE_DOWNLOAD_DIR

# Prefer the measured STLBPS repair for tuning; callers can select competition QEMU.
QEMU_BIN_DIR="${QEMU_BIN_DIR:-$HOME/opt/qemu-10.0.2-stlbps/bin}"
case "$PATH" in
"$QEMU_BIN_DIR"|"$QEMU_BIN_DIR":*) ;;
*) PATH="$QEMU_BIN_DIR:$PATH" ;;
esac
export QEMU_BIN_DIR PATH

cd "$_venuos_repo_root" || return 1

unset _venuos_repo_root _venuos_arch _venuos_musl_path
