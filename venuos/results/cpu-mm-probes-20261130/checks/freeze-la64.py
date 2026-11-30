from pathlib import Path
import importlib,json,shutil,subprocess,sys
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
sys.path.insert(0,str(ROOT/'venuos/scripts'));base=importlib.import_module('buildstorm-baseline')
out=HERE/'candidate-la64';out.mkdir();manifest=base.freeze(out,['la64'],True,1)
old=ROOT/'venuos/logs/mossos-20261123/frozen92-original-la64/assets/la64';assets=out/'assets/la64'
for name in ['code.fd','vars-template.fd']:shutil.copyfile(old/name,assets/name)
manifest['assets']['la64']['kernel_sha256']={str(p.relative_to(assets)):base.sha256(p) for p in assets.rglob('*') if p.is_file()}
config=ROOT/'venuos/configs/build-loongarch64-qemu-heap-prefault.toml'
patch=subprocess.check_output(['git','diff','HEAD','--binary','--','*.rs','os/StarryOS/kernel/Cargo.toml'],cwd=ROOT);assert not patch
(out/'working-tree.patch').write_bytes(patch)
manifest.update(kernel_kind='starry',measurement='Current source LA64 selected production config for CPU/MM diagnostics',source_worktree=dict(production_clean=True,source_commit=subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT,text=True).strip()),build_config=dict(path=str(config),sha256=base.sha256(config)),firmware_provenance=dict(directory=str(old),note='Exact existing production firmware and vars template; newly built kernel and matching current sidecars.'))
base.write_json(out/'manifest.json',manifest);base.verify_kernel_files(assets,manifest['assets']['la64'])
prepared_path=HERE/'prepared.json';d=json.loads(prepared_path.read_text());shutil.copyfile(prepared_path,HERE/'prepared-before-la64-refresh.json')
p=ROOT/'venuos/experiments/cpu-mm-probes/run.py';s=p.read_text();oldpath="ROOT / 'venuos/logs/mossos-20261123/frozen92-original-la64'";assert oldpath in s;s=s.replace(oldpath,"ROOT / 'venuos/logs/cpu-mm-probes-20261130/candidate-la64'");p.write_text(s)
d['inputs']['la64']['venuos']=dict(directory=str(out),manifest=manifest)
for name in d['sources']:d['sources'][name]=base.sha256(ROOT/name)
d['la64_source_revision']='Historical b03b67f frozen ELF failed exact-current-executable validation before boot. Freeze current 3e2ca58 LA64 build with unchanged selected production configuration and historical firmware/vars. No benchmark samples discarded.'
base.write_json(prepared_path,d);print('LA64_CURRENT_FROZEN',manifest['assets']['la64']['kernel_sha256']['starryos'])
