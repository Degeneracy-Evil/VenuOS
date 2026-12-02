export PATH=/root/.cargo/bin:/usr/local/bin:/usr/bin:/bin
export HOME=/root RUSTUP_HOME=/root/.rustup CARGO_HOME=/root/.cargo
export RUSTUP_TOOLCHAIN=nightly-2026-05-28 CARGO_NET_OFFLINE=true
unset http_proxy https_proxy all_proxy HTTP_PROXY HTTPS_PROXY ALL_PROXY CARGO_HTTP_PROXY
cd /tmp || exit 1
set -eu
for trial in 0 1 2; do
 mkdir "/tmp/parallel-build-$trial"
 cd "/tmp/parallel-build-$trial"
 t0=$(cut -d' ' -f1 /proc/uptime)
pids=""
for idx in 1 2 3 4; do
 (cargo new --vcs none project$idx && cd project$idx && cargo build --offline --quiet && test "$(./target/debug/project$idx)" = 'Hello, world!') &
 pids="$pids $!"
done
for pid in $pids; do wait "$pid" || exit 1; done
 t1=$(cut -d' ' -f1 /proc/uptime)
 awk -v t0="$t0" -v t1="$t1" -v n="$trial" 'BEGIN { printf "PARALLEL_ROUND %d %.2f\n", n, t1-t0 }'
done
echo FOUR_CRATES_OK
