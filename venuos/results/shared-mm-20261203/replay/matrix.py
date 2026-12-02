import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import selectors
import shlex
import signal
import subprocess
import time
d=Path(os.environ['SHARED_MM_DATA']).resolve()
root=Path(os.environ['SHARED_MM_ROOT']).resolve()
spec=importlib.util.spec_from_file_location('runner',Path(__file__).with_name('runner.py'))
runner=importlib.util.module_from_spec(spec);spec.loader.exec_module(runner)
strip=lambda raw:re.sub(rb'\x1b\[[0-?]*[ -/]*[@-~]',b'',raw)
def boot(arm,round_id,index,work,identity):
 out=d/f'{arm}-r{round_id}-boot{index}';out.mkdir()
 kernel=Path(identity['kernel_file']);initrd=identity['initrd_file']
 command=['python3',str(root/'venuos/scripts/qemu_pinning.py'),'--vcpus','8','--housekeeping','1','--node','1','--report',str(out/'placement.json'),'--',str(runner.qemu),'-machine','virt','-cpu','rv64,svvptc=on','-nographic','-m','8G','-smp','8','-no-reboot','-bios','default','-kernel',str(kernel)]
 if initrd:command+=['-initrd',initrd]
 command+=['-drive',f'id=disk0,if=none,format=raw,file={d/"node1.img"},snapshot=on','-device','virtio-blk-device,drive=disk0,bus=virtio-mmio-bus.0','-device','virtio-net-device,netdev=net','-netdev','user,id=net']
 (out/'cmd.txt').write_text(shlex.join(command)+'\n')
 runner.save(out/'inputs.json',identity)
 results=[];alive=False;sent=False;err=None;buf=b''
 with (out/'console.log').open('wb',buffering=0) as log,selectors.DefaultSelector() as sel:
  proc=subprocess.Popen(command,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,start_new_session=True,bufsize=0)
  sel.register(proc.stdout,selectors.EVENT_READ)
  deadline=time.monotonic()+55
  try:
   while work and time.monotonic()<deadline:
    if not sel.select(.5):
     if proc.poll() is not None:break
     continue
    chunk=os.read(proc.stdout.fileno(),65536)
    if not chunk:break
    log.write(chunk);buf+=chunk
    clean=strip(buf).replace(b'\r',b'')
    if b'panicked at' in clean and b'\n' in clean.split(b'panicked at',1)[1]:
     # Keep the remaining panic line already present or the next short read.
     err='guest panic';time.sleep(.14)
     while sel.select(.02):
      extra=os.read(proc.stdout.fileno(),65536)
      if not extra:break
      log.write(extra)
     break
    if not sent and re.search(rb'(?:^|\n)(?:starry:[^\n]*#|#)\s*$',clean):
     alive=True;mode,n=work[0]
     command_line=f'/shared-mm {round_id} {mode} {n}; echo MM_CELL_RC=$?\n'
     proc.stdin.write(command_line.encode());sent=True;buf=b'';deadline=time.monotonic()+35
     continue
    done=re.search(rb'(?:^|\n)MM_CELL_RC=(\d+)\n',clean)
    if done:
     mode,n=work.pop(0);rows=[l for l in clean.splitlines() if l.startswith(b'MM_RESULT ')]
     ok=done[1]==b'0' and clean.splitlines().count(b'MM_PROBE_PASS')==1 and len(rows)==1
     row={}
     if ok:
      row=dict(w.split('=') for w in rows[0].decode().split()[1:])
      row={k:(v if k=='mode' else int(v)) for k,v in row.items()}
      assert row['mode']==mode and row['workers']==n and row['round']==round_id and row['checksum']==509256 and row['pages']==4096 and row['ns']>=row['active_ns']>0 and 0<=row['cpu_samples']<=n
     results.append({'mode':mode,'workers':n,'outcome':'pass' if ok else 'guest program or marker failed','row':row})
     sent=False;buf=clean[done.end():];deadline=time.monotonic()+35
     # The shell prompt can share the preceding command status packet.
     if work:
      mode,n=work[0];proc.stdin.write(f'/shared-mm {round_id} {mode} {n}; echo MM_CELL_RC=$?\n'.encode());sent=True;buf=b''
  finally:
   if proc.poll() is None:
    proc.terminate()
    try:proc.wait(timeout=7)
    except subprocess.TimeoutExpired:os.killpg(proc.pid,signal.SIGKILL);proc.wait()
   proc.stdin.close();proc.stdout.close()
  if sent:
   mode,n=work.pop(0);results.append({'mode':mode,'workers':n,'outcome':err or 'guest exit or timeout'})
 if alive:
  pl=json.loads((out/'placement.json').read_text());assert pl['node']==1 and len(set(pl['vcpu_cpus']))==8 and len(pl['emulator_cpus'])==1
 runner.save(out/'result.json',{'rows':results,'round':round_id,'arm':arm,'entered_shell':alive,'console_sha256':runner.sha(out/'console.log')})
 print(out.name,[(x['mode'],x['workers'],x['outcome']) for x in results],flush=True)
 return alive
def main():
 runner.plan.bind('120-147',1)
 disk=d/'node1.img';template=d/'disk.img';image=json.loads((d/'image.json').read_text())
 assert disk.stat().st_ino!=template.stat().st_ino and runner.sha(disk)==image['files']['disk.img']
 elf=Path(os.environ['SHARED_MM_MOSS_ELF']);frozen=json.loads((Path(__file__).parents[1]/'inputs/venuos-frozen.json').read_text())
 arms={'moss':('87d4eded51a672c2c988f9c110dd364134fe714a',elf,None),'venuos':(frozen['source'],Path(os.environ['SHARED_MM_VENUOS_BIN']),Path(os.environ['SHARED_MM_VENUOS_INITRD']))}
 for round_id,order in enumerate(([1,2,4,8],[8,4,2,1],[2,8,1,4]),1):
  for arm in (['moss','venuos'] if round_id!=2 else ['venuos','moss']):
   source,k,i=arms[arm]
   ident={'source':source,'kernel_file':str(k),'kernel_sha256':runner.sha(k),'initrd_file':str(i) if i else None,'initrd_sha256':runner.sha(i) if i else None,'probe_sha256':image['files']['shared-mm'],'disk_sha256':image['files']['disk.img'],'qemu_sha256':runner.sha(runner.qemu),'cpus':'120-147','node':1,'vcpus':8,'guest_memory':'8G','round':round_id}
   assert ident['qemu_sha256']=='85f981567e93630a99118066682e2baae2894411fa6dedf6fc4e6dd15150af99'
   assert ident['initrd_sha256']==(None if arm=='moss' else frozen['assets']['starryos.initramfs.cpio'])
   assert ident['kernel_sha256']==('69d6f5ba0143ab9eff1a57e5ed05bc9017a3762ceb1e36a8b1c94f65155650b4' if arm=='moss' else frozen['assets']['starryos.bin'])
   work=[(['thread','process'][(round_id-1+j+b)%2],n) for j,n in enumerate(order) for b in [0,1]]
   idx=0;empty=0
   while work:
    idx+=1
    if boot(arm,round_id,idx,work,ident):empty=0
    else:
     empty+=1
     if empty>=2:raise RuntimeError((arm,round_id,'two pre-program boot failures',work))
if __name__=='__main__':main()
