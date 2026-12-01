#!/usr/bin/env bash
# Reconstruct the frozen candidate and give xtask --since a real comparison commit.
set -euo pipefail
results=$(realpath "${1:?usage: checks.sh RUN/regression REF}")
base_ref=${2:?commit before the ax-net candidate}
scripts=$(dirname "$(realpath "$0")")
repository=$(git -C "$scripts" rev-parse --show-toplevel)
candidate=$(realpath "$results/../candidate-rv64")
patch="$candidate/working-tree.patch"
unset HTTP_PROXY HTTPS_PROXY ALL_PROXY FTP_PROXY http_proxy https_proxy all_proxy ftp_proxy CARGO_HTTP_PROXY
export NO_PROXY='*' no_proxy='*' CARGO_TERM_COLOR=never
frozen_commit=$(python3 - "$candidate" <<'PY'
import hashlib, json, sys
from pathlib import Path
stage = Path(sys.argv[1])
manifest = json.loads((stage/"manifest.json").read_text())
actual = hashlib.sha256((stage/"working-tree.patch").read_bytes()).hexdigest()
if actual != manifest["source_patch_sha256"]:
    raise SystemExit("frozen source patch checksum mismatch")
print(manifest["commit"])
PY
)
reference=$(git -C "$repository" rev-parse --verify "$base_ref^{commit}")
checkout=$(mktemp -d "$results/xtask-checkout-XXXXXXXX")
git clone --quiet --shared --no-checkout "$repository" "$checkout"
git -C "$checkout" checkout --quiet --detach "$frozen_commit"
if [[ -s "$patch" ]]; then
    git -C "$checkout" apply --index "$patch"
    git -C "$checkout" -c user.name=Verification -c user.email=verification@localhost \
        -c core.hooksPath=/dev/null commit --quiet --no-gpg-sign -m 'test(ax-net): verify frozen loopback candidate'
fi
git -C "$checkout" merge-base --is-ancestor "$reference" HEAD
if git -C "$checkout" diff --quiet "$reference" HEAD -- net/ax-net; then
    echo 'The reference does not select a committed ax-net change in this frozen checkout.' >&2
    exit 1
fi
cd "$checkout"
source venuos/env.sh
export CARGO_TARGET_DIR="$checkout/target"
export PATH="$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin:$PATH"
cargo xtask clippy --package ax-net > "$results/clippy-detail.log" 2>&1
cargo xtask test --since "$reference" > "$results/unit-detail.log" 2>&1
python3 - "$scripts" "$results" <<'PY'
from pathlib import Path
import sys
sys.path.insert(0,sys.argv[1])
from results import cargo_checks
cargo_checks(Path(sys.argv[2]))
PY
