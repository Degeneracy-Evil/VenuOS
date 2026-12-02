from pathlib import Path
import gzip,hashlib,json,shutil
ROOT=Path('/home/wzy/Venuos');D=ROOT/'venuos/logs/fault-publication-20261130';LA=ROOT/'venuos/logs/la64-mprotect-20261130'
def read(p):return json.loads(p.read_text())
def sha(b):return hashlib.sha256(b).hexdigest()
assert read(D/'validation-state.json')['state']=='complete'
assert read(D/'checks/immutability.json')['passed']
compress={'.log','.txt','.patch','.commands'}
allow={'.json','.log','.txt','.patch','.commands','.toml','.py'}
for base in [D,LA]:
 out=ROOT/'venuos/results'/base.name
 assert not out.exists(),out
 out.mkdir(parents=True)
 compressed={}
 def put(rel,data,force=False):
  rel=Path(rel);p=out/rel
  if force or p.suffix in compress:
   rel=Path(str(rel)+'.gz');p=out/rel
   compressed[str(rel)]=dict(decoded_path=str(rel)[:-3],decoded_bytes=len(data),decoded_sha256=sha(data))
   data=gzip.compress(data,mtime=0)
  p.parent.mkdir(parents=True,exist_ok=True);p.write_bytes(data)
 for p in sorted(base.rglob('*')):
  if not p.is_file() or p.is_symlink():continue
  rel=p.relative_to(base)
  if p.suffix not in allow or 'assets' in rel.parts or 'qemu-bin' in rel.parts:continue
  if any(part.startswith('build-') for part in rel.parts[:-1]):continue
  if 'CMakeFiles' in rel.parts:continue
  if p.stat().st_size>8_000_000:raise RuntimeError(('unexpected large evidence',str(p)))
  if p.suffix=='.json':read(p)
  target=Path('checks')/rel if len(rel.parts)==1 and p.suffix=='.json' else rel
  if p.name in {'audit.py','archive.py','validate.py','pipeline.py'}:target=Path('drivers')/p.name
  put(target,p.read_bytes())
 # Snapshot executed dependency sources, not full Rust implementation copies.
 sources=set()
 for p in base.rglob('prepared.json'):
  data=read(p)
  for key in ['sources','driver_sources','functional_sources']:
   for name in data.get(key,{}):sources.add(ROOT/name)
  for arch,programs in data.get('programs',{}).items():
   for program in programs.values():
    source=Path(program['source']);sources.update(source.rglob('*.c'));sources.update(source.rglob('*.h'));sources.add(source/'CMakeLists.txt')
 for folder in ['fault-publication','la64-mprotect']:
  sources.update((ROOT/'venuos/experiments'/folder).glob('*.py'))
 for name in ['venuos/experiments/cpu-mm-probes/probe.c','venuos/scripts/buildstorm-baseline.py','venuos/scripts/run-frozen-buildstorm.py','venuos/scripts/qemu_pinning.py','venuos/scripts/run-qemu.sh','venuos/configs/build-riscv64-qemu-fork-defer-flush.toml','venuos/configs/build-loongarch64-qemu-heap-prefault.toml','venuos/configs/build-loongarch64-qemu-mprotect-unchanged.toml']:
  sources.add(ROOT/name)
 source_index={}
 for p in sorted(sources):
  assert p.is_file(),p
  rel=p.relative_to(ROOT);data=p.read_bytes();source_index[str(rel)]=sha(data)
  put(Path('sources')/rel,data,force=True)
 put('checks/source-sha256.json',(json.dumps(source_index,indent=2)+'\n').encode())
 put('checks/archive.json',(json.dumps(dict(campaign=base.name,source_log_directory=str(base),validation_directory=str(D),omitted='Images, firmware, executables, ELF, full Rust backup copies and generated build trees are retained locally, not copied here.',compression='All .log/.txt/.patch/.commands and dependency snapshots are losslessly gzip compressed with mtime=0. Original absolute paths describe the actual run; they are not rewritten on archive.',functional_scope_note=read(D/'checks/immutability.json')['scope_note']),indent=2)+'\n').encode())
 put('compression.json',(json.dumps(compressed,indent=2)+'\n').encode())
 index={str(p.relative_to(out)):sha(p.read_bytes()) for p in sorted(out.rglob('*')) if p.is_file()}
 (out/'sha256.json').write_text(json.dumps(index,indent=2)+'\n')
 for rel,digest in index.items():
  p=out/rel;data=p.read_bytes();assert sha(data)==digest
  if p.suffix=='.gz':
   decoded=gzip.decompress(data);meta=compressed[rel];assert sha(decoded)==meta['decoded_sha256'] and len(decoded)==meta['decoded_bytes']
   if meta['decoded_path'].endswith('.json'):json.loads(decoded)
  elif p.suffix=='.json':json.loads(data)
 print(out,len(index),'files',sum(p.stat().st_size for p in out.rglob('*') if p.is_file()),'bytes',flush=True)
