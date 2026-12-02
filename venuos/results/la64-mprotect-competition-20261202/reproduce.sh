#!/usr/bin/env bash
# From any checkout containing 5d2f5819: bash archive/reproduce.sh OUTPUT [REPO].
set -euo pipefail
[[ $# -ge 1 && $# -le 2 ]] || { echo "usage: $0 OUTPUT [REPO]" >&2; exit 2; }
archive=$(dirname "$(realpath "$0")")
out=$(realpath -m "$1")
repo=$(git -C "${2:-.}" rev-parse --show-toplevel)
export VENUOS_EXPERIMENT_REPO="$repo"
sha=5d2f5819f634a68df8f658a1ca77b293d1869251
vars=${OVMF_VARS_TEMPLATE:-/tmp/ostool/ovmf/loongarch64/vars.fd}
test "$(git -C "$repo" rev-parse "$sha^{commit}")" = "$sha"
if [[ -e "$out" && ! -f "$out/.la-mprotect-reproduction" ]]; then
    echo "Choose a fresh output directory. Existing directory: $out" >&2
    exit 1
fi
mkdir -p "$out"
touch "$out/.la-mprotect-reproduction"
dir="$out/subsystems/la-mprotect"
mkdir -p "$dir" "$out/frozen/assets/la64" "$out/image-cache"
# The reference contains only environment identity. Both kernel ELFs are rebuilt.
python3 - "$archive/inputs.json" "$out/frozen" "$vars" <<'PY'
import hashlib,json,pathlib,shutil,sys
source, output, vars_file = map(pathlib.Path, sys.argv[1:])
inputs=json.loads(source.read_text())
env=inputs['platform']
bios=pathlib.Path('/tmp/ostool/ovmf/loongarch64/code.fd')
for path, digest in ((vars_file,env['firmware']['vars-template.fd']),(bios,env['firmware']['code.fd'])):
    assert hashlib.sha256(path.read_bytes()).hexdigest()==digest,path
asset=dict(smp=12, memory="8G", qemu=str(pathlib.Path.home()/'opt/qemu-10.0.2/bin/qemu-system-loongarch64'),
           qemu_sha256=env['qemu_sha256'],image=str(pathlib.Path.home()/'sdcard-la-pub.img'),
           image_sha256=env['official_image_sha256'],kernel_sha256=env['firmware'])
(output/'manifest.json').write_text(json.dumps(dict(assets=dict(la64=asset)),indent=2)+'\n')
shutil.copyfile(vars_file,output/'assets/la64/vars-template.fd')
PY
for name in run.sh matrix.py guest.c candidate.toml workload-scope.json; do
    if [[ -e "$dir/$name" ]]; then cmp "$archive/source/$name" "$dir/$name"; else cp "$archive/source/$name" "$dir/$name"; fi
done
git -C "$repo" show "$sha:venuos/configs/build-loongarch64-qemu-heap-prefault.toml" > "$dir/control.toml"
(cd "$dir" && sha256sum run.sh matrix.py guest.c candidate.toml control.toml workload-scope.json > inputs.sha256)
bash "$dir/run.sh"
if [[ -f "$dir/official-control/screen-result.json" && -f "$dir/official-candidate/screen-result.json" ]]; then
    python3 "$archive/collect.py" "$dir" "$out/archive" --complete
else
    python3 "$archive/collect.py" "$dir" "$out/archive"
    python3 - "$out/archive/micro.json" <<'PY2'
import json,sys
with open(sys.argv[1]) as stream:
    assert not json.load(stream)["gate"]["passed"], "positive screen requires the formal pair"
print("Paired micro screen did not reach the preregistered gate.")
PY2
fi
