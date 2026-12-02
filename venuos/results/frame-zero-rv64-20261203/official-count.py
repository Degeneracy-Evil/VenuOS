"""Count whole-script calls using the selected native kernel and the original judged workload."""
import argparse,hashlib,importlib,json,os,sys
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('root',type=Path);p.add_argument('dir',type=Path);p.add_argument('kernel',type=Path);p.add_argument('initrd',type=Path);p.add_argument('disk',type=Path);p.add_argument('plugin',type=Path);a=p.parse_args()
a.dir=a.dir.resolve();a.dir.mkdir()
sys.path.insert(0,str(a.root.resolve()/'venuos/scripts'))
b=importlib.import_module('buildstorm-baseline')
q=Path.home()/'opt/qemu-10.0.2/bin/qemu-system-riscv64'
def sha(path):
 with open(path,'rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
out=a.dir/'counts.txt';script='( /fault-plan begin && /bin/sh /glibc/buildstorm_testcode.sh; rc=$?; /fault-plan end; exit $rc )'
manifest={'affinity_mode':'qmp-vcpu','requested_node':0,'guest_command':script,'official_workload':True,
          'assets':{'rv64':{'qemu':str(q),'image':str(a.disk.resolve())}},
          'qemu_extra_args':['-plugin',str(a.plugin.resolve())+',out='+str(out)]}
qargv=[str(q),'-machine','virt','-cpu','rv64,svvptc=on','-smp','8','-m','8G','-nographic','-bios','default','-kernel',str(a.kernel.resolve()),'-initrd',str(a.initrd.resolve()),'-drive',f'id=disk0,if=none,format=raw,file={a.disk.resolve()},snapshot=on','-device','virtio-blk-device,drive=disk0,bus=virtio-mmio-bus.0','-device','virtio-net-device,netdev=net','-netdev','user,id=net']
manifest.update(measurement='diagnostic counters only; original on-disk /glibc/buildstorm_testcode.sh; two markers on a private image',source='b3c9a40b',kernel=sha(a.kernel),initrd=sha(a.initrd),plugin=sha(a.plugin),qemu=sha(q))
b.write_json(a.dir/'manifest.json',manifest)
r=b.run_round(a.dir,manifest,'rv64',1,3600,qemu_command=qargv);assert r['ok'],r
cs=[list(map(int,l.split())) for l in out.read_text().splitlines()]
assert {(w,s,k) for w,s,k,n,z in cs}=={(0,s,k) for s in range(5) for k in range(3)}
assert sum(n for w,s,k,n,z in cs if s<2)>0
b.write_json(a.dir/'count-result.json',{'scope':'complete original BuildStorm script, includes toolchain/minibuild/full compile; profiling time excluded','run_result':r,'counts':cs})
