set -eu
/bin/sh /reference-mini.sh
for trial in 0 1 2; do
    start=$(cut -d' ' -f1 /proc/uptime)
    (
export PATH=/root/.cargo/bin:/usr/local/bin:/usr/bin:/bin
export HOME=/root RUSTUP_HOME=/root/.rustup CARGO_HOME=/root/.cargo
export RUSTUP_TOOLCHAIN=nightly-2026-05-28 CARGO_NET_OFFLINE=true
unset http_proxy https_proxy all_proxy HTTP_PROXY HTTPS_PROXY ALL_PROXY CARGO_HTTP_PROXY
mkdir "/tmp/four-$trial" && cd "/tmp/four-$trial" || exit 1
pids=""
for idx in 1 2 3 4; do
 (cargo new --vcs none project$idx && cd project$idx && cargo build --offline --quiet && test "$(./target/debug/project$idx)" = 'Hello, world!') &
 pids="$pids $!"
done
for pid in $pids; do wait "$pid" || exit 1; done
echo FOUR_CRATES_OK

    )
    stop=$(cut -d' ' -f1 /proc/uptime)
    awk -v i="$trial" -v t0="$start" -v t1="$stop" 'BEGIN { printf "FOUR_ROUND %d %.2f\n", i, t1-t0 }'
done
echo PARALLEL_DONE
