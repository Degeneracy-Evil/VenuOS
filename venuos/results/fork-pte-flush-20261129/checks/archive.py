from pathlib import Path
import gzip,hashlib,json,shutil,subprocess
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent;OUT=ROOT/'venuos/results/fork-pte-flush-20261129'
read=lambda p:json.loads(p.read_text());sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
assert read(HERE/'pipeline-state.json')['state']=='complete'
assert read(HERE/'timing/status.json')['state']=='complete'
assert read(HERE/'clone3-runtime-result.json')['passed']
assert read(HERE/'clone3-linux-result.json')['passed']
assert read(HERE/'linux-functional-result.json')['state']=='complete'
OUT.mkdir(parents=True)
def copy(source,target):
 p=OUT/target;p.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(source,p)
def files(source,target):
 for p in source.iterdir():
  if p.is_file() and p.suffix in ('.json','.jsonl','.log','.txt','.tsv','.py','.toml','.patch','.commands'):
   copy(p,Path(target)/p.name)
files(HERE,'checks');files(HERE/'candidate','candidate');files(HERE/'candidate-premature-freeze','invalid-premature-freeze')
copy(HERE/'qemu-bin/qemu-system-riscv64','drivers/qemu-system-riscv64')
files(HERE/'timing','timing')
for r in read(HERE/'timing/completed.json'):
 d=Path(r['directory']);t=Path('timing')/d.name;files(d,t);files(d/'rv64-1',t/'rv64-1')
files(HERE/'counts','counts');files(HERE/'counts/rv64-1','counts/rv64-1')
for p in (HERE/'site-observer').iterdir():
 if p.is_file():copy(p,Path('site-observer')/p.name)
copy(ROOT/'venuos/logs/svvptc-support-20261129/candidate/manifest.json','control/manifest.json')
copy(HERE/'analysis.json','summary.json')
paths=['os/StarryOS/kernel/Cargo.toml','os/StarryOS/kernel/src/mm/aspace/backend/cow.rs','venuos/configs/build-riscv64-qemu-fork-defer-flush.toml']
manifest=dict(head_before_changes=subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT,text=True).strip(),files={p:sha(ROOT/p) for p in paths},candidate_kernel=read(HERE/'candidate/manifest.json')['assets']['rv64']['kernel_sha256'],scope='Default-off RV64 candidate. Preserve prior unrelated user worktree files. Frozen large ELF, BIN, QEMU and disks remain local; hashes are archived.')
(OUT/'sources.json').write_text(json.dumps(manifest,indent=2)+'\n')
compressed={}
for p in sorted(OUT.rglob('*')):
 if p.is_file() and (p.suffix in ('.log','.patch') or p.name in ('judge.txt','kernel-symbols.txt','count-sites-addr2line.txt')):
  raw=p.read_bytes();target=p.with_name(p.name+'.gz');target.write_bytes(gzip.compress(raw,mtime=0));compressed[str(p.relative_to(OUT))]=dict(path=str(target.relative_to(OUT)),uncompressed_sha256=sha(p),uncompressed_bytes=len(raw));p.unlink()
(OUT/'compression-index.json').write_text(json.dumps(compressed,indent=2)+'\n')
manifest={str(p.relative_to(OUT)):sha(p) for p in sorted(OUT.rglob('*')) if p.is_file() and p.name!='sha256.json'}
(OUT/'sha256.json').write_text(json.dumps(manifest,indent=2)+'\n');print('ARCHIVED',len(manifest),'files')
