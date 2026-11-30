from pathlib import Path
import gzip,hashlib,json,shutil,subprocess
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
OUT=ROOT/'venuos/results/sfence-residual-20261129'
read=lambda p:json.loads(p.read_text())
sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
assert read(HERE/'post-native-state.json')['state']=='complete'
CALIB=Path(read(HERE/'calibration-selected.json')['directory'])
assert read(CALIB/'result.json')['passed']
assert read(HERE/'functional-state.json')['state']=='complete'
analysis=read(HERE/'analysis.json')
plan=read(HERE/'timing/plan.json');assert plan['driver_sha256']==sha(ROOT/'venuos/scripts/sfence-model-experiment.py')
for name,digest in plan['dependencies'].items():assert sha(ROOT/'venuos/scripts'/name)==digest
for name,digest in read(CALIB/'result.json')['source_sha256'].items():assert sha(ROOT/'venuos/experiments/sfence-model'/name)==digest
assert not subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)
OUT.mkdir(parents=True)
def copy(source,target):
 target=OUT/target;target.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(source,target)
def selected(source,target,names):
 for name in names:
  p=source/name
  if p.is_file():copy(p,Path(target)/name)
def run_files(source,target):
 for pattern in ('*.json','*.txt','*.tsv','*.log'):
  for path in source.glob(pattern):
   if path.is_file():copy(path,Path(target)/path.name)
selected(HERE,'checks',['functional-state.json','functional-first-state.json','functional-qemu-commands.jsonl','functional-mm-off.log','functional-mm-on.log','functional-file-off.log','functional-file-on.log','calibration-v2.log','calibration-v3.log','patch-dry-run.log','configure-command.json','configure.log','build.log','seams-final.log'])
selected(HERE,'inputs',['source.json','source-audit.json','measurement-state.json','post-native-state.json','post-native-first-state.json','calibration-selected.json','qemu-page-sfence.patch'])
selected(HERE,'drivers',['setup-model.py','functional.py','functional-first.py','run-measurements.py','post-native.py','post-native-retry.py','count-syscalls.py','analyze.py','archive.py'])
copy(HERE/'qemu-bin/qemu-system-riscv64','drivers/qemu-system-riscv64')
selected(HERE/'timing','timing',['plan.json','status.json','completed.json','comparison.json'])
for row in read(HERE/'timing/completed.json'):
 source=Path(row['directory']);target=Path('timing')/source.name
 run_files(source,target);run_files(source/'rv64-1',target/'rv64-1')
run_files(CALIB,'calibration')
run_files(HERE/'calibration-v2','calibration/failed-entry-v2')
for p in CALIB.glob('*.elf'):copy(p,Path('calibration')/p.name)
for p in (HERE/'calibration-v2').glob('*.elf'):copy(p,Path('calibration/failed-entry-v2')/p.name)
for system in ('venuos','linux'):
 source=HERE/('count-'+system);target=Path('profiles')/system
 run_files(source,target);run_files(source/'rv64-1',target/'rv64-1')
for system,source in plan['sources'].items():
 copy(Path(source['directory'])/'manifest.json',Path('inputs')/system/'manifest.json')
copy(HERE/'analysis.json','summary.json')
old=ROOT/'venuos/results/svvptc-20261129'
selected(old,'prior',['summary.json','historical-reference.json'])
selected(ROOT/'venuos/results/tlb-20261129','prior',['prior-map-range-callers.json'])
manifest=dict(head_before_report='52007b7',kernel_source_commit=analysis['kernel_source_commit'],source_sha256={str(p.relative_to(ROOT)):sha(p) for p in [ROOT/'venuos/scripts/sfence-model-experiment.py',*(ROOT/'venuos/experiments/sfence-model').iterdir()] if p.is_file()},scope='No production Rust changes. Original user worktree files remain outside this archive and commit.')
(OUT/'sources.json').write_text(json.dumps(manifest,indent=2)+'\n')
compressed={}
for path in sorted(OUT.rglob('*')):
 if not path.is_file() or path.suffix=='.gz':continue
 if '.log' in path.name or path.name=='judge.txt' or path.suffix in ('.elf','.patch'):
  relative=str(path.relative_to(OUT));raw=path.read_bytes();target=path.with_name(path.name+'.gz');assert not target.exists();target.write_bytes(gzip.compress(raw,mtime=0))
  compressed[relative]=dict(path=str(target.relative_to(OUT)),uncompressed_sha256=sha(path),uncompressed_bytes=len(raw));path.unlink()
(OUT/'compression-index.json').write_text(json.dumps(compressed,indent=2)+'\n')
files={str(p.relative_to(OUT)):sha(p) for p in sorted(OUT.rglob('*')) if p.is_file() and p.name!='sha256.json'}
(OUT/'sha256.json').write_text(json.dumps(files,indent=2)+'\n')
print('ARCHIVED',len(files),'files',sum((OUT/name).stat().st_size for name in files),'bytes')
