import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import selectors
import shlex
import shutil
import signal
import subprocess
import sys
import time
D=Path(os.environ['SHARED_MM_DATA']).resolve()
ROOT=Path(os.environ['SHARED_MM_ROOT']).resolve()
qemu=Path(os.environ.get('SHARED_MM_QEMU',Path.home()/'opt/qemu-10.0.2/bin/qemu-system-riscv64'))
spec=importlib.util.spec_from_file_location('plan',ROOT/'venuos/experiments/fault-plan/run.py')
plan=importlib.util.module_from_spec(spec);spec.loader.exec_module(plan)
def sha(p):
 with p.open('rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
def save(p,d):p.write_text(json.dumps(d,indent=2)+'\n')
def collect(cmd,out,round_id):
 guest=f'/shared-mm {round_id}; echo MM_PROBE_EXIT=$?'
 prompt=re.compile(rb'(?:^|[\r\n])(?:starry:[^\r\n]*#|root@[^\r\n]*[#$]|#)\s*$')
 exit_re=re.compile(rb'(?:^|[\r\n])MM_PROBE_EXIT=(\d+)[\r\n]')
 with (out/'console.log').open('wb',buffering=0) as log, selectors.DefaultSelector() as sel:
  proc=subprocess.Popen(cmd,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,bufsize=0,start_new_session=True)
  deadline=time.monotonic()+180;sel.register(proc.stdout,selectors.EVENT_READ);sent=False;tail=b''
  try:
   while time.monotonic()<deadline:
    if proc.poll() is not None:break
    if not sel.select(1):continue
    chunk=os.read(proc.stdout.fileno(),65536)
    if not chunk:break
    log.write(chunk);tail=(tail+chunk)[-16384:]
    if not sent and prompt.search(tail):
     proc.stdin.write(guest.encode()+b'\n');sent=True
    if exit_re.search(tail):break
    if b'MM_PROBE_FAIL ' in tail:break
  finally:
   if proc.poll() is None:
    proc.terminate()
    try:proc.wait(timeout=8)
    except subprocess.TimeoutExpired:os.killpg(proc.pid,signal.SIGKILL);proc.wait()
   proc.stdout.close();proc.stdin.close()
def trial(args):
 plan.bind(args.cpus,args.node)
 source=D/'disk.img';disk=args.disk.resolve(); metadata=json.loads((D/'image.json').read_text())
 assert disk.is_file() and disk!=source and disk.stat().st_ino!=source.stat().st_ino
 check=disk.with_suffix('.verified.json')
 st=disk.stat()
 if check.exists():
  v=json.loads(check.read_text());assert v==[str(disk),st.st_ino,st.st_size,st.st_mtime_ns,metadata['files']['disk.img']]
 else:
  h=sha(disk);assert h==metadata['files']['disk.img'];save(check,[str(disk),st.st_ino,st.st_size,st.st_mtime_ns,h])
 kernel=args.kernel.resolve();initrd=args.initrd.resolve() if args.initrd else None
 identity={'kernel':sha(kernel),'initrd':sha(initrd) if initrd else None,'qemu':sha(qemu),'disk':metadata['files']['disk.img'],'probe':metadata['files']['shared-mm'],'source':args.source,'node':args.node,'cpus':args.cpus,'round':args.round,'cpu':'rv64,svvptc=on','vcpus':12,'memory':'8G'}
 out=args.out.resolve();out.mkdir(parents=True)
 save(out/'inputs.json',identity)
 q=[str(qemu),'-machine','virt','-cpu',identity['cpu'],'-nographic','-m','8G','-smp','12','-no-reboot','-bios','default','-kernel',str(kernel)]
 if initrd:q+=['-initrd',str(initrd)]
 q+=['-drive',f'id=disk0,if=none,format=raw,file={disk},snapshot=on','-device','virtio-blk-device,drive=disk0,bus=virtio-mmio-bus.0','-device','virtio-net-device,netdev=net','-netdev','user,id=net']
 launch=['python3',str(ROOT/'venuos/scripts/qemu_pinning.py'),'--vcpus','12','--housekeeping','1','--node',str(args.node),'--report',str(out/'placement.json'),'--',*q]
 (out/'cmd.txt').write_text(shlex.join(launch)+'\n')
 collect(launch,out,args.round)
 lines=(out/'console.log').read_text(errors='replace').splitlines()
 assert lines.count('MM_PROBE_PASS')==lines.count('MM_PROBE_EXIT=0')==1, (out, lines[-4:])
 rows=[]
 for line in lines:
  if line.startswith('MM_RESULT '):
   vals=dict(word.split('=') for word in line.split()[1:]); vals={k:int(v) if k!='mode' else v for k,v in vals.items()}; rows.append(vals)
 assert len(rows)==8 and {(r['mode'],r['workers']) for r in rows}=={(m,n) for m in ['process','thread'] for n in [1,2,4,8]}
 assert all(r['round']==args.round and r['ns']>=r['active_ns']>0 and r['pages']==4096 and r['checksum']==509256 and 0<=r['cpu_samples']<=r['workers'] for r in rows)
 p=json.loads((out/'placement.json').read_text());assert p['node']==args.node and len(set(p['vcpu_cpus']))==12 and len(p['emulator_cpus'])==1
 save(out/'result.json',{'inputs':identity,'vcpu_cpus':p['vcpu_cpus'],'emulator_cpus':p['emulator_cpus'],'rows':rows,'console_sha256':sha(out/'console.log')})
 print(args.source,args.round,[r['ns']//1000 for r in rows],flush=True)
if __name__=='__main__':
 p=argparse.ArgumentParser()
 for k in ['disk','kernel','out']:p.add_argument('--'+k,type=Path,required=True)
 p.add_argument('--initrd',type=Path);p.add_argument('--round',type=int,choices=range(1,4),required=True);p.add_argument('--source',required=True);p.add_argument('--node',type=int,required=True);p.add_argument('--cpus',required=True)
 trial(p.parse_args())
