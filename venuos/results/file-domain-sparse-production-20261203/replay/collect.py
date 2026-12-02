"""Collect direct production vs sparse64 evidence with original RV measurements."""
from pathlib import Path
import argparse,gzip,hashlib,io,json,shutil,tarfile
p=argparse.ArgumentParser();p.add_argument('study',type=Path);p.add_argument('out',type=Path);a=p.parse_args()
d=a.study.resolve();s=d/'inode-sparse-product';o=a.out;o.mkdir(parents=True,exist_ok=True)
def cp(src,dest):
 f=o/dest;f.parent.mkdir(exist_ok=True,parents=True);shutil.copyfile(src,f)
for src,name in [(s/'registration.json','registration.json'),(s/'assessment.json','assessment.json'),(s/'disjoint/comparison.json','disjoint.json'),(s/'overlap/comparison.json','overlap.json'),(s/'cargo-screen.json','cargo.json'),(s/'assess.py','replay/assess.py'),(s/'run.sh','replay/run.sh'),(s/'collect.py','replay/collect.py'),(s/'cargo.py','replay/cargo.py')]:cp(src,name)
t=d/'inode-overlap'
for name in ['probe.c','image.json','delta.bin','delta.json','verified.log','run.py','matrix.py','prepare.sh','image.py']:cp(t/name,'overlap-fixture/'+name)
for name,src in [('control',d/'venuos/frozen.json'),('candidate',d/'inode-sparse/kernel/frozen.json')]:cp(src,'kernels/'+name+'.json')
(o/'kernels/sparse64.patch.gz').write_bytes(gzip.compress((d/'inode-sparse/source.patch').read_bytes(),mtime=0))
(o/'replay.json').write_text(json.dumps(dict(image='For same-range timing reconstruct inode-open8.img as described in file-domain-contention-20261203 then run its replay/image_delta.py restore <inode-open8.img> <overlap.img> overlap-fixture/delta.bin overlap-fixture/delta.json. Use another independent inode containing exactly the same image hash, with QEMU snapshot=on. Apply kernels/sparse64.patch.gz to the original b3c9a40b855abe88208d8c6a442fa6628a5ea56b for the candidate, then use the original private-read-around-minshall config, same QEMU. Matrix modes one/open/many mean same inode shared handle, same inode reopened, different inodes respectively.',checks='Every participant prewarms all eight files and verifies each page byte. Every timed process loads the first byte from the same page range; 8 workers read the first 512 pages each. Total page loads=4096, with expected sum N * sum(1 + i%251 for i in 0..4096/N); control many uses same-offset pages on different inodes. Each worker check and aggregate are both checked in the guest. SMP pinning and timing validated for every ABI run. All 1/2/4/8 results retained.',cargo='Identical exact miniature Cargo fixture from file-domain-capacity-20261203 with its archived image delta; all 24 offline Cargo artifacts executed. Official multicrate is separately named and archived.'),indent=2)+'\n')
folders=[s/'disjoint',s/'overlap',*s.glob('cargo-?-*')]
with tarfile.open(o/'serial.tar.xz','w:xz',preset=1) as tf:
 for folder in sorted(folders):
  for f in sorted(folder.rglob('*')):
   if f.name not in {'console.log','inputs.json','placement.json','affinity.json','cmd.txt','result.json','sample.json','guest-command.txt'}:continue
   b=f.read_bytes();ti=tarfile.TarInfo(str(f.relative_to(d)));ti.mode=0o644;ti.size=len(b);tf.addfile(ti,io.BytesIO(b))
with tarfile.open(o/'serial.tar.xz') as tf:assert sum(x.name.endswith('console.log') for x in tf)==18
