"""Native node-1 comparison of two file-domain kernel builds with identical disks."""
import argparse
import hashlib
import json
from pathlib import Path
import sys
s=Path(__file__).resolve().parent;study=s.parent
sys.path.insert(0,str(study/'inode-overlap'))
import matrix as m
r=m.runner
p=argparse.ArgumentParser()
p.add_argument('--out',required=True,type=Path);p.add_argument('--candidate',required=True,type=Path)
p.add_argument('--control',type=Path,default=study/'venuos')
p.add_argument('--shapes',action='store_true')
a=p.parse_args()
r.plan.bind('120-147',1)
m.d=a.out.resolve();m.d.mkdir(exist_ok=False)
image=study/('inode-shapes' if a.shapes else 'inode-overlap');meta=json.loads((image/'image.json').read_text())
assert r.sha(image/'node1.img')==meta['files']['disk.img']
(m.d/'node1.img').symlink_to((image/'node1.img').resolve())
for rd in range(1,4):
 for arm in (['control','candidate'] if rd%2 else ['candidate','control']):
  k=(a.control if arm=='control' else a.candidate).resolve()
  assets=json.loads((k/'frozen.json').read_text())
  paths={n:k/n for n in ['starryos.bin','starryos.initramfs.cpio']}
  for n,path in paths.items():assert r.sha(path)==assets['assets'][n]
  ident={'source_manifest':assets,'kernel_file':str(paths['starryos.bin']),'kernel_sha256':assets['assets']['starryos.bin'],'initrd_file':str(paths['starryos.initramfs.cpio']),'initrd_sha256':assets['assets']['starryos.initramfs.cpio'],'probe_sha256':meta['files']['shared-mm'],'disk_sha256':meta['files']['disk.img'],'qemu_sha256':r.sha(r.qemu),'node':1,'cpus':'120-147','vcpus':8,'guest_memory':'8G'}
  order=([1,2,4,8],[8,4,2,1],[2,8,1,4])[rd-1]
  work=[(['one','many','open'][(rd-1+j+i)%3],n) for j,n in enumerate(order) for i in range(3)]
  if a.shapes:
   blocks=([1,37,64],[64,37,1],[37,64,1])[rd-1]
   work=[(f'{pool}-{block}',8) for j,block in enumerate(blocks) for pool in (['one','many'] if (j+rd)%2 else ['many','one'])]
  assert m.boot(arm,rd,1,work,ident) and not work
  rec=json.loads((m.d/f'{arm}-r{rd}-boot1/result.json').read_text())
  assert len(rec['rows'])==(6 if a.shapes else 12) and all(x['outcome']=='pass' for x in rec['rows'])
