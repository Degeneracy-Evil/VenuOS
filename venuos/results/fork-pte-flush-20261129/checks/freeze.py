from pathlib import Path
import importlib,json,subprocess,sys
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
sys.path.insert(0,str(ROOT/'venuos/scripts'));base=importlib.import_module('buildstorm-baseline')
base.TARGETS={'rv64':(base.TARGETS['rv64'][0],12,'riscv64')}
output=HERE/'candidate';output.mkdir()
manifest=base.freeze(output,['rv64'],True,1)
config=ROOT/'venuos/configs/build-riscv64-qemu-fork-defer-flush.toml'
paths=['os/StarryOS/kernel/Cargo.toml','os/StarryOS/kernel/src/mm/aspace/backend/cow.rs']
patch=subprocess.check_output(['git','diff','HEAD','--binary','--',*paths],cwd=ROOT)
(output/'working-tree.patch').write_bytes(patch)
manifest.update(kernel_kind='starry',measurement='RV64 fork child flush candidate; Svvptc remains enabled in timing',
 source_worktree=dict(dirty=True,production_patch_sha256=base.sha256(output/'working-tree.patch'),baseline_commit='2c71015',production_paths=paths),
 build_config=dict(path=str(config),sha256=base.sha256(config)),build_environment=dict(DWARF='1',BACKTRACE='1',toolchain='nightly-2026-09-04'))
base.write_json(output/'manifest.json',manifest)
base.verify_kernel_files(output/'assets/rv64',manifest['assets']['rv64'])
print(json.dumps(manifest),flush=True)
