from pathlib import Path
import datetime,hashlib,json,subprocess
ROOT=Path('/home/wzy/Venuos');D=ROOT/'venuos/logs/fault-publication-20261130';LA=ROOT/'venuos/logs/la64-mprotect-20261130'
expected={};digests={};records=[]
def read(p):return json.loads(p.read_text())
def add(p,h):
 p=Path(p);assert p.is_file(),str(p)
 assert expected.setdefault(str(p),h)==h,(str(p),'conflicting expected hash')
def visit(d):
 if isinstance(d,list):
  for x in d:visit(x)
 elif isinstance(d,dict):
  if isinstance(d.get('path'),str) and isinstance(d.get('sha256'),str):add(d['path'],d['sha256'])
  for key in ['original','private_source']:
   if isinstance(d.get(key),str) and key+'_sha256' in d:add(d[key],d[key+'_sha256'])
  for key in ['sources','driver_sources','functional_sources']:
   if key in d:
    for p,h in d[key].items():add(ROOT/p,h)
  if 'programs' in d:
   for programs in d['programs'].values():
    for program in programs.values():add(Path(program['source'])/'src/main.c',program['source_sha256'])
  for build in d.get('builds',[]):
   if 'compiler_sha256' in build:
    compiler=build['command'][0] if 'command' in build else next(x.split('=',1)[1] for x in build['commands'][0] if x.startswith('-DCMAKE_C_COMPILER='));add(compiler,build['compiler_sha256'])
  if 'inputs' in d and isinstance(d['inputs'],dict):
   for arch,systems in d['inputs'].items():
    for system,info in systems.items():
     if not isinstance(info,dict) or 'manifest' not in info:continue
     asset=info['manifest']['assets'][arch];directory=Path(info['directory'])
     for name,h in asset['kernel_sha256'].items():add(directory/'assets'/arch/name,h)
     add(asset['qemu'],asset['qemu_sha256']);add(asset['image'],asset['image_sha256'])
  for v in d.values():visit(v)
for base in [D/'detail',D/'detail-v2',D/'control',D/'candidate',D/'functional',LA,LA/'control',LA/'candidate']:
 p=base/'prepared.json';assert p.exists();visit(read(p))
for p,h in sorted(expected.items()):
 path=Path(p);st=path.stat();identity=(st.st_dev,st.st_ino,st.st_size,st.st_mtime_ns)
 if identity not in digests:
  with path.open('rb') as f:digests[identity]=hashlib.file_digest(f,'sha256').hexdigest()
 assert digests[identity]==h,p
 records.append(dict(path=p,sha256=h,size=st.st_size,device=st.st_dev,inode=st.st_ino,mtime_ns=st.st_mtime_ns))
 print('verified',p,flush=True)
 (D/'checks/immutable-files.json').write_text(json.dumps(records,indent=2)+'\n')
functional=read(D/'functional/functional.json');assert functional['state']=='complete'
for directory in functional['completed']:
 p=Path(directory);r=read(p/'results.json');assert r['passed'] and r['cases']==['private','mm','exec']
 q=read(p/'qemu-actual.json');a=q['args'];assert a[a.index('-smp')+1]=='12' and a[a.index('-m')+1]=='8G'
 assert not set(a)&{'-plugin','-gdb','-icount'} and any('snapshot=on' in x for x in a)
 if r['arch']=='rv64':assert a[a.index('-cpu')+1]=='rv64,svvptc=on'
 pin=read(p/'affinity.json');assert pin['state'] in ['pinned','exited'] and pin['vcpu_cpus']==list(range(90,114,2)) and pin['emulator_cpus']==[114,116]
 assert pin.get('returncode',0)==0 and [v['host_cpu'] for v in pin['vcpus']]==list(range(90,114,2))
 text=(p/'console.log').read_text(errors='replace')
 if (p/'serial.log').exists():text+=(p/'serial.log').read_text(errors='replace')
 for marker in ['PRIVATE_CACHE_BACKING_PASSED','ALL TESTS PASSED','STARRY_EXEC_CACHE_OK','FUNCTION_ALL_PASS']:assert marker in text,(p,marker)
 assert 'FUNCTION_FAIL:' not in text
assert subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)==(D/'pin-candidate-formatted.patch').read_bytes()
result=dict(passed=True,completed=datetime.datetime.now().astimezone().isoformat(),files=records,unique_inodes=len(digests),functional_environments=4,functional_case_executions=12,
 scope_note='functional/prepared.json inherits the parent file-read scope/binaries fields. Actual functional programs, commands, markers, source hashes and image injection are the programs/functional_sources fields and per-run records; this audit does not rewrite frozen execution metadata.')
(D/'checks/immutability.json').write_text(json.dumps(result,indent=2)+'\n')
