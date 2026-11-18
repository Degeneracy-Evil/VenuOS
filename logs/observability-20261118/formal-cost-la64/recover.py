#!/usr/bin/env python3
"""Recover FAILED capture for diagnostics; never relax the production analyzer gate."""
import base64,collections,gzip,hashlib,importlib,json,pathlib,re,struct,subprocess,sys
ROOT=pathlib.Path('/home/wzy/Venuos'); B=pathlib.Path(__file__).resolve().parent
O=B/'recovery-invalid';O.mkdir(exist_ok=True)
sys.path.insert(0,str(ROOT/'venuos/scripts'));a=importlib.import_module('analyze-observations')
console=B/'observe/la64-1/console.log';meta=None;current=None;artifacts={};markers=[]
with console.open() as stream:
 for line in stream:
  line=line.rstrip('\r\n')
  if line.startswith('VENUOS_OBSERVATION_META '):meta=json.loads(line.split(' ',1)[1])
  if line.startswith(('BUILDSTORM_','VENUOS_PROFILE_PASS','VENUOS_OBSERVATION_PASS','Error:')):markers.append(line)
  if len(artifacts)==2:continue # Official failure tail repeats already exported lines.
  if line.startswith('VENUOS_ARTIFACT_BEGIN '):
   assert current is None
   m=re.fullmatch(r'VENUOS_ARTIFACT_BEGIN kind=(\w+) bytes=(\d+) encoding=base64-gzip',line);kind,count=m.groups()
   assert kind not in artifacts
   current=(kind,int(count),(O/(kind.lower()+'.gz')).open('wb'))
  elif line.startswith('VENUOS_ARTIFACT_DATA '):
   assert current;current[2].write(base64.b64decode(line.split(' ',1)[1],validate=True))
  elif line.startswith('VENUOS_ARTIFACT_END '):
   assert current and line.endswith('kind='+current[0]);kind,count,f=current;f.close();p=O/(kind.lower()+'.gz');assert p.stat().st_size==count
   artifacts[kind]={'compressed_bytes':count,'sha256':hashlib.sha256(p.read_bytes()).hexdigest()};current=None
assert current is None and set(artifacts)=={'EVENTS','MAPPINGS'}
kinds=collections.Counter();minutes=collections.defaultdict(collections.Counter);kept=[];first=2**64;last=0;outside=0
with gzip.open(O/'events.gz','rb') as f:
 while chunk:=f.read(160*65536):
  assert len(chunk)%160==0
  for e in struct.iter_unpack('<20Q',chunk):
   assert 1<=e[0]<=6 and e[1]>0
   kinds[e[0]]+=1;first=min(first,e[1]);last=max(last,e[1]);minutes[(e[1]-meta['begin_ns'])//60_000_000_000][e[0]]+=1
   outside+=not(meta['begin_ns']<=e[1]<=meta['end_ns'])
   if e[0] in (1,4,5,6):kept.append(e)
assert {str(k):v for k,v in kinds.items()}==meta['kinds']
assert sum(kinds.values())+meta['lost']==meta['events']
mappings=json.loads(gzip.decompress((O/'mappings.gz').read_bytes()))
kernel=B.parent/'prepared-final-la64/assets/la64/starryos';disk=B.parent/'prepared-final-la64/rootfs.img'
syms=subprocess.check_output(['nm','-Pg','--defined-only',str(kernel)],text=True)
with console.open() as f:prefix=f.read(20000)
assert int(re.search(r'(?m)^__someboot_main T ([0-9a-fA-F]+)',syms)[1],16)==int(re.search(r'Jumping to main entry point at (0x[0-9a-fA-F]+)',prefix)[1],16)
cpu=[e for e in kept if e[0]==4];syscalls=[]
for e in kept:
 if e[0]==1:
  ret=e[6] if e[6]<2**63 else e[6]-2**64
  syscalls.append((e[3],e[2],e[1],e[4],e[5],ret,e[7],e[8],e[12:20]))
futex=[r for r in syscalls if r[3]==98]
a.distributions(O,syscalls,futex,kept)
report={'valid':False,'diagnostic_only':True,'metadata':meta,'artifacts':artifacts,'retained_events':sum(kinds.values()),'kinds':dict(kinds),'first_event_ns':first,'last_event_ns':last,'window_seconds':(meta['end_ns']-meta['begin_ns'])/1e9,'retained_span_seconds':(last-first)/1e9,'outside_window':outside,'markers':markers,'cpu_user':sum(e[5]==1 for e in cpu),'cpu_kernel':sum(e[5]==0 for e in cpu),'cpu_depth_limit':sum(e[7]==0 for e in cpu),'futex_samples':len(futex),'minutes':dict(minutes),'source_sha256':hashlib.sha256(console.read_bytes()).hexdigest()}
report['symbols']=a.symbols(O,cpu,mappings,kernel,disk,'loongarch64',kept)
(O/'report.json').write_text(json.dumps(report,indent=2)+'\n')
print(json.dumps({k:v for k,v in report.items() if k not in ('minutes','markers')},indent=2),flush=True)
