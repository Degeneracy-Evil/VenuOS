set -eu
export PATH=/root/.cargo/bin:/usr/local/bin:/usr/bin:/bin:/sbin:/usr/sbin
export HOME=/root RUSTUP_HOME=/root/.rustup CARGO_HOME=/root/.cargo
export RUSTUP_TOOLCHAIN=nightly-2026-05-28 CARGO_NET_OFFLINE=true
unset http_proxy https_proxy all_proxy HTTP_PROXY HTTPS_PROXY ALL_PROXY CARGO_HTTP_PROXY FTP_PROXY ftp_proxy
cargo --version
rustc --version
cd /tmp
cargo new --vcs none reference-mini
cd reference-mini
for trial in 0 1 2 3; do
  CARGO_TARGET_DIR="/tmp/mini-target-$trial"
  export CARGO_TARGET_DIR
  t0=$(cut -d' ' -f1 /proc/uptime)
  cargo build --offline --quiet
  t1=$(cut -d' ' -f1 /proc/uptime)
  test "$("$CARGO_TARGET_DIR/debug/reference-mini")" = 'Hello, world!'
  awk -v t0="$t0" -v t1="$t1" -v trial="$trial" 'BEGIN { printf "MINI_ROUND %d %.2f\n", trial, t1-t0 }'
done
echo MINI_OK
