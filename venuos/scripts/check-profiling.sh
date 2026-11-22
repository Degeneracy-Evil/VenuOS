#!/usr/bin/env bash
# Host CLI integration checks; no guest kernel or timing benchmark is built.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
# xtask has no standalone host-tool build command. Match its qperf analyzer
# build (starry/perf/harness.rs), including the SVG feature and target path.
cargo build --manifest-path tools/qperf/analyzer/Cargo.toml --release \
    --target-dir tools/qperf/target --features flamegraph
python3 -m unittest discover -s venuos/scripts -p test_qperf_exports.py
