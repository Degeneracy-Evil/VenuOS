"""Boot one fixed kernel, assert complete contents, and optionally count frozen baseline call sites."""
import argparse, hashlib, importlib.util, json, os, re, shlex, subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('root',type=Path);p.add_argument('disk',type=Path);p.add_argument('kernel',type=Path);p.add_argument('initrd',type=Path);p.add_argument('out',type=Path);p.add_argument('--plugin',type=Path);a=p.parse_args()
a.root=a.root.resolve();a.out=a.out.resolve();a.out.mkdir()
spec=importlib.util.spec_from_file_location('plan',a.root/'venuos/experiments/fault-plan/run.py');m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)
m.bind('60-85',0);scripts=a.root/'venuos/scripts'
qemu=Path.home()/'opt/qemu-10.0.2/bin/qemu-system-riscv64'
q=[str(qemu),'-machine','virt','-cpu','rv64,svvptc=on','-smp','12','-m','8G','-nographic','-bios','default','-kernel',str(a.kernel.resolve()),'-initrd',str(a.initrd.resolve()),'-drive',f'id=disk0,if=none,format=raw,file={a.disk.resolve()},snapshot=on','-device','virtio-blk-device,drive=disk0,bus=virtio-mmio-bus.0','-device','virtio-net-device,netdev=net','-netdev','user,id=net']
if a.plugin:q+=['-plugin',str(a.plugin.resolve())+',out='+str(a.out/'counts.txt')]
cmd=['python3',str(scripts/'qemu_pinning.py'),'--vcpus','12','--housekeeping','1','--node','0','--report',str(a.out/'placement.json'),'--',*q]
(a.out/'command.txt').write_text(shlex.join(cmd)+'\n')
m.collect(cmd,a.out,False)
lines=(a.out/'console.log').read_text(errors='replace').splitlines()
assert lines.count('FRAME_PASS')==lines.count('FAULT_PLAN_EXIT=0')==1,lines[-10:]
rows=[dict(name=g[1],round=int(g[2]),ns=int(g[3]),sum=int(g[4])) for l in lines if (g:=re.fullmatch(r'FRAME_RESULT name=(base|policy|file) round=([01]) ns=(\d+) sum=(\d+)',l))]
assert [(x['name'],x['round']) for x in rows]==[('base',0),('policy',0),('file',0),('policy',1),('base',1),('file',1)]
assert all(x['ns']>0 and x['sum']==(509256 if x['name']=='file' else 8192*73) for x in rows)
if a.plugin:
 counts=[list(map(int,l.split())) for l in (a.out/'counts.txt').read_text().splitlines()]
 assert {(w,s,b) for w,s,b,n,z in counts}=={(w,s,b) for w in range(6) for s in range(5) for b in range(3)}
 for w,row in enumerate(rows):
  row['counts']=[{'site':s,'bucket':b,'calls':n,'bytes':z} for wi,s,b,n,z in counts if w==wi]
  if row['name']=='base':
   assert sum(z for wi,s,b,n,z in counts if w==wi and s<2 and b==0)>=32*1024*1024
def sha(path):
 with open(path,'rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
(a.out/'result.json').write_text(json.dumps(dict(kernel=sha(a.kernel),initrd=sha(a.initrd),qemu=sha(qemu),plugin=sha(a.plugin) if a.plugin else None,rows=rows,console=sha(a.out/'console.log'),placement=json.loads((a.out/'placement.json').read_text())),indent=2)+'\n')
