from pathlib import Path
import ast,datetime,gzip,hashlib,json,subprocess
ROOT=Path('/home/wzy/Venuos');D=ROOT/'venuos/logs/hotspot-audit-20261201';OUT=ROOT/'venuos/results/hotspot-audit-20261201'
def read(p):return json.loads(p.read_text())
def sha(p):
 with Path(p).open('rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
def write(p,d):p.parent.mkdir(parents=True,exist_ok=True);p.write_text(json.dumps(d,indent=2)+'\n')
assert read(D/'resume-pipeline-state.json')['state']=='complete' and read(D/'aligned-pipeline-state.json')['state']=='complete'
for name in ['resume-pipeline.log','aligned-pipeline.log']:assert 'PRODUCTION_RUST_RESTORED' in (D/name).read_text()
assert read(D/'summary.json')['passed'] and read(D/'alignment-summary.json')['passed']
assert not subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)
text=(D/'clippy.log').read_text(errors='replace');assert 'passed checks: 169, failed checks: 0, skipped checks: 0' in text and 'all clippy checks passed' in text
expected={}
def add(p,h):
 p=Path(p);assert p.is_file(),str(p);assert expected.setdefault(str(p),h)==h,(p,'conflicting digest')
def visit(d):
 if isinstance(d,list):
  for x in d:visit(x)
 elif isinstance(d,dict):
  if isinstance(d.get('path'),str) and isinstance(d.get('sha256'),str):add(d['path'],d['sha256'])
  for name in ['original','private_source','qemu','image']:
   if isinstance(d.get(name),str) and name+'_sha256' in d:add(d[name],d[name+'_sha256'])
  for key in ['sources','driver_sources','hotspot_sources']:
   for p,h in d.get(key,{}).items():add(ROOT/p,h)
  if 'compiler_sha256' in d and 'command' in d:add(d['command'][0],d['compiler_sha256'])
  if 'directory' in d and 'manifest' in d:
   directory=Path(d['directory'])
   for arch,asset in d['manifest']['assets'].items():
    for name,h in asset['kernel_sha256'].items():add(directory/'assets'/arch/name,h)
    if arch=='la64' and 'starryos.bin' in asset['kernel_sha256']:add(directory/'assets/la64/esp/EFI/BOOT/BOOTLOONGARCH64.EFI',asset['kernel_sha256']['starryos.bin'])
  for value in d.values():visit(value)
for base in [D/'runs',D/'aligned-runs']:visit(read(base/'prepared.json'))
for path in read(D/'plan.json')['source_backups']:
 b=subprocess.check_output(['git','show','9198b19:'+path],cwd=ROOT);assert (ROOT/path).read_bytes()==b;add(ROOT/path,hashlib.sha256(b).hexdigest())
records=[];cache={}
for name,h in sorted(expected.items()):
 p=Path(name);st=p.stat();identity=(st.st_dev,st.st_ino,st.st_size,st.st_mtime_ns)
 if identity not in cache:cache[identity]=sha(p)
 assert cache[identity]==h,name
 records.append(dict(path=name,sha256=h,size=st.st_size,inode=st.st_ino,mtime_ns=st.st_mtime_ns))
 print('verified',name,flush=True)
write(D/'checks/immutable-inputs.json',dict(passed=True,files=records,unique_inodes=len(cache)))
for label,cmd in [('seams',['venuos/scripts/check-seams.sh']),('diff-check',['git','diff','--check'])]:
 with (D/'checks'/(label+'.log')).open('w') as f:r=subprocess.run(cmd,cwd=ROOT,stdout=f,stderr=subprocess.STDOUT)
 assert r.returncode==0,label
for p in (ROOT/'venuos/experiments/hotspot-audit').glob('*.py'):ast.parse(p.read_text(),filename=str(p))
# Owned emulator cleanup is checked without touching other sessions.
owned=[]
for p in Path('/proc').iterdir():
 if not p.name.isdigit():continue
 try:args=(p/'cmdline').read_bytes().split(b'\0');exe=(p/'exe').readlink()
 except (FileNotFoundError,PermissionError,ProcessLookupError):continue
 if 'qemu-system-' in exe.name and any(str(D).encode() in a for a in args):owned.append(int(p.name))
assert not owned,owned
write(D/'checks/final-audit.json',dict(passed=True,completed=datetime.datetime.now().astimezone().isoformat(),production_base='9198b19',production_rust_restored=True,clippy_checks=169,diagnostic_windows=11,raw_mprotect_calls=72,baseline_windows=8,aligned_windows=3,diagnostic_source_patch_sha256=sha(D/'diagnostic.patch'),first_attempt=read(D/'pipeline-state.json'),recovered_execution=read(D/'resume-pipeline-state.json'),alignment_execution=read(D/'aligned-pipeline-state.json'),retained_failure_notes=['capture-recovery.json','analysis-revisions.json'],remaining_owned_qemus=owned,limits=['No native alignment speedup or new BuildStorm score.','No new complete aligned-configuration SMP/permission/fragmentation regression matrix.','The raw resumed matrix retains its historical parser error field; state=complete, retained failure snapshot, resume history and every per-run result are audited independently.']))
assert not OUT.exists(),OUT
OUT.mkdir(parents=True);compressed={}
def put(rel,data,force=False):
 rel=Path(rel)
 if force or rel.suffix in {'.log','.txt','.patch','.commands'}:
  target=Path(str(rel)+'.gz');compressed[str(target)]=dict(decoded_path=str(rel),decoded_sha256=hashlib.sha256(data).hexdigest(),decoded_bytes=len(data));rel=target;data=gzip.compress(data,mtime=0)
 p=OUT/rel;p.parent.mkdir(parents=True,exist_ok=True);p.write_bytes(data)
for p in sorted(D.rglob('*')):
 if not p.is_file() or p.is_symlink():continue
 rel=p.relative_to(D)
 if 'original' in rel.parts or 'assets' in rel.parts or 'qemu-bin' in rel.parts:continue
 if p.name in {'archive.log','finalize.log','work-state.json'}:continue
 if p.suffix not in {'.json','.log','.patch','.py','.toml','.commands'}:continue
 assert p.stat().st_size<8_000_000,p
 if p.suffix=='.json':read(p)
 target=Path('checks')/rel if len(rel.parts)==1 and p.suffix=='.json' else rel
 if p.name in {'pipeline.py','resume-pipeline.py','aligned-pipeline.py','instrument.py','archive.py'}:target=Path('drivers')/p.name
 put(target,p.read_bytes())
source_paths=set((ROOT/'venuos/experiments/hotspot-audit').iterdir())
for name in ['venuos/experiments/fault-publication/run.py','venuos/experiments/fault-publication/qemu-wrapper.py','venuos/experiments/file-read-probes/run.py','venuos/experiments/file-read-probes/probe.c','venuos/experiments/cpu-mm-probes/run.py','venuos/experiments/cpu-mm-probes/qemu-exec.py','venuos/scripts/buildstorm-baseline.py','venuos/scripts/run-frozen-buildstorm.py','venuos/scripts/qemu_pinning.py','venuos/scripts/run-qemu.sh','venuos/configs/build-riscv64-qemu-fork-defer-flush.toml','venuos/configs/build-loongarch64-qemu-mprotect-unchanged.toml']:
 source_paths.add(ROOT/name)
source_index={}
for p in sorted(source_paths):
 if not p.is_file() or p.suffix not in {'.py','.c','.toml','.sh'}:continue
 rel=p.relative_to(ROOT);source_index[str(rel)]=sha(p);put(Path('source')/rel,p.read_bytes(),force=True)
write(OUT/'checks/source-sha256.json',source_index)
write(OUT/'checks/archive.json',dict(source=str(D),omitted='Large disks, ELF, firmware, executables and complete Rust backups are retained locally. Diagnostic Rust is stored only as a patch against 9198b19.',inheritance='Prepared records preserve parent experiment notes; actual diagnostic inputs, scope, frozen manifests and command records determine this experiment.',compression='Logs, patches, command files and dependency snapshots are lossless gzip with mtime=0.'))
write(OUT/'compression.json',compressed)
index={str(p.relative_to(OUT)):sha(p) for p in sorted(OUT.rglob('*')) if p.is_file()};write(OUT/'sha256.json',index)
for rel,h in index.items():
 p=OUT/rel;assert sha(p)==h
 if rel in compressed:
  b=gzip.decompress(p.read_bytes());meta=compressed[rel];assert len(b)==meta['decoded_bytes'] and hashlib.sha256(b).hexdigest()==meta['decoded_sha256']
 elif p.suffix=='.json':read(p)
print('ARCHIVE_OK',len(index),'files',flush=True)
