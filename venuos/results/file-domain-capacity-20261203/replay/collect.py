"""Collect finalized file-domain capacity data without copying kernel or disk binaries."""
from pathlib import Path
import argparse, gzip, hashlib, json, shutil, tarfile, io, statistics
p=argparse.ArgumentParser()
p.add_argument('study',type=Path);p.add_argument('output',type=Path)
a=p.parse_args(); d=a.study.resolve(); out=a.output.resolve();out.mkdir(exist_ok=True)
c=d/'inode-cap64'; dg=d/'inode-cap64-diag'; m=d/'inode-memory'; real=d/'inode-cap64-real'
def copy(src,name):
 to=out/name;to.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(src,to)
def packed(src,name):
 to=out/name;to.parent.mkdir(parents=True,exist_ok=True);to.write_bytes(gzip.compress(src.read_bytes(),mtime=0))
def read(path):return json.loads(path.read_text())
def write(name,value):(out/name).write_text(json.dumps(value,indent=2)+'\n')
for arm,base in [('native',d/'venuos'),('high16',d/'inode-hash/kernel'),('high64',c/'kernel'),('diagnostic',dg/'kernel')]:
 copy(base/'frozen.json',f'kernels/{arm}.json')
for src,dst in [(c/'source.patch','kernels/high64.patch.gz'),(dg/'diag.patch','kernels/diagnostic.patch.gz')]: packed(src,dst)
for src,dst in [(c/'registration.json','registration.json'),(c/'gate.json','prerequisite.json'),(c/'primary/comparison.json','primary.json'),(c/'shapes/comparison.json','shapes.json'),(dg/'summary.json','diagnostic.json'),(dg/'diagnostic.toml','kernels/diagnostic.toml'),(dg/'report.log','diagnostic.txt'),(m/'comparison.json','memory/stages.json'),(m/'probe.c','memory/probe.c'),(m/'image.json','memory/image.json'),(m/'run.py','memory/original-run.py'),(d/'inode-sparse/registration.json','sparse-next.json'),(real/'registration.json','replication-registration.json'),(real/'cargo-screen.json','cargo.json'),(real/'repeat/comparison.json','replication.json'),(real/'inputs.sha256','cargo.inputs'),(real/'cargo.py','replay/original-cargo.py')]:copy(src,dst)
for fn in ['collect.py','screen.py','diag-comparison.json','replay.json']:
 copy(d/'inode-cap64-evidence'/fn,('replay/'+fn if fn.endswith('.py') else fn))
for v in ['delta.bin','delta.json','verified.log']:copy(d/'inode-cap64-evidence/memory'/v,'memory/'+v)
for fn in ['delta.bin','delta.json','verified.log','mini-guest.sh']:copy(d/'inode-cap64-evidence/cargo'/fn,'cargo/'+fn)
op=read(c/'primary/comparison.json');sp=read(c/'shapes/comparison.json');rep=read(real/'repeat/comparison.json');cargo=read(real/'cargo-screen.json');mem=read(m/'comparison.json')
assert len(op)==len(rep)==12 and len(sp)==6
for tab in [op,rep,sp]:
 for row in tab.values():
  for side in ['control','candidate']:
   assert all(v['checksum']==509256 and v['pages']==4096 and v['cpu_samples']==v['workers'] for v in row[side])
single='open/1'
write('decision.json',dict(original_source='b3c9a40b855abe88208d8c6a442fa6628a5ea56b',comparison='Times are high64/high16 for native micro and original-production/high64 arms for miniCargo (ratio candidate/control). No official contest score was measured.',primary_gates={k:op[k]['median_ratio'] for k in ['one/1','open/1','many/1','one/8','open/8','many/8']},first_gate_pass=all(op[k]['median_ratio']<=1.05 for k in ['open/1','many/1','one/1','many/8']) and all(op[k]['median_ratio']<=.9 for k in ['one/8','open/8']) and all(x['median_ratio']<=1.05 for x in sp.values()),open_single_repeat=rep[single]['paired_ratios'],open_single_all_six_median=statistics.median(op[single]['paired_ratios']+rep[single]['paired_ratios']),cargo_gate=cargo,additional_heap_bytes_for_255=mem['differential_heap_bytes_for_255_more_inodes'],memory='Three boots per mode and build. The recorded allocations count requested RustHeap bytes. /proc/meminfo2 does not identify a specific retaining Weak owner.'))
folders=[c/'primary',c/'shapes',real/'repeat',dg,*m.glob('high16-*-*'),*m.glob('high64-*-*'),*real.glob('cargo-?-*')]
targets=set()
for folder in folders:
 for path in folder.rglob('*'):
  if path.name in {'console.log','placement.json','affinity.json','inputs.json','cmd.txt','result.json','sample.json','guest-command.txt'} and path.is_file():targets.add(path)
with tarfile.open(out/'serial.tar.xz','w:xz',preset=1) as tf:
 for path in sorted(targets):
  b=path.read_bytes();rec=tarfile.TarInfo(str(path.relative_to(d)));rec.size=len(b);rec.mode=0o644;tf.addfile(rec,io.BytesIO(b))
with tarfile.open(out/'serial.tar.xz') as tf:assert sum(x.name.endswith('console.log') for x in tf)==38, sum(x.name.endswith('console.log') for x in tf)
