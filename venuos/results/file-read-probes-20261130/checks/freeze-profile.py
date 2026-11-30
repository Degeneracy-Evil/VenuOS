from pathlib import Path
import importlib,subprocess,sys
ROOT=Path('/home/wzy/Venuos');sys.path.insert(0,str(ROOT/'venuos/scripts'))
base=importlib.import_module('buildstorm-baseline')
out=ROOT/'venuos/logs/file-read-probes-20261130/profile-kernel';out.mkdir()
manifest=base.freeze(out,['rv64'],True,1)
assert not subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)
(out/'working-tree.patch').write_bytes(b'')
config=ROOT/'venuos/experiments/file-read-probes/build-riscv64-metrics.toml'
manifest.update(measurement='Diagnostic only: unchanged current production source plus existing fault-stage metrics feature',build_config=dict(path=str(config),sha256=base.sha256(config)))
base.write_json(out/'manifest.json',manifest);base.verify_kernel_files(out/'assets/rv64',manifest['assets']['rv64'])
print('PROFILE_FROZEN',flush=True)
