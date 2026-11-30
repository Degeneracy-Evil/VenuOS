# Opt in to the qperf-compatible emulator; competition timing keeps QEMU 10.0.2.
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/env.sh"
export PATH="$HOME/opt/qemu-11.1.1/bin:$HOME/opt/perf-tools/bin:$PATH"
