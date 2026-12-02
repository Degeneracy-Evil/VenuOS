import argparse,json,os,re,selectors,signal,subprocess,sys,time,shlex
from pathlib import Path
d=Path(__file__).resolve().parent
sys.path.insert(0,str(d.parent))
import runner as r
p=argparse.ArgumentParser();p.add_argument('--kernel',type=Path,required=True);p.add_argument('--arm',required=True);a=p.parse_args()
r.plan.bind('120-147',1)
k=a.kernel.resolve();f=json.loads((k/'frozen.json').read_text());img=json.loads((d/'image.json').read_text())
disk=d/'node1.img';assert disk.stat().st_ino!=(d/'template.img').stat().st_ino and r.sha(disk)==img['files']['disk.img']
for n in ['starryos.bin','starryos.initramfs.cpio']:assert r.sha(k/n)==f['assets'][n]
ref=shlex.split((d.parent/'cells8/venuos-r1-boot1/cmd.txt').read_text())
for rd in [1,2,3]:
 for mode in (['one','many'] if rd%2 else ['many','one']):
  out=d/f'{a.arm}-{mode}-{rd}';out.mkdir()
  cmd=ref.copy()
  for key,val in [('--report',out/'placement.json'),('-kernel',k/'starryos.bin'),('-initrd',k/'starryos.initramfs.cpio'),('-drive',f'id=disk0,if=none,format=raw,file={disk},snapshot=on')]:cmd[cmd.index(key)+1]=str(val)
  (out/'cmd.txt').write_text(shlex.join(cmd)+'\n')
  r.save(out/'inputs.json',{'arm':a.arm,'kernel':f,'disk':img['files']['disk.img'],'qemu':r.sha(r.qemu),'mode':mode,'round':rd})
  with (out/'console.log').open('wb',buffering=0) as log, selectors.DefaultSelector() as sel:
   pr=subprocess.Popen(cmd,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,start_new_session=True,bufsize=0)
   limit=time.monotonic()+100;sel.register(pr.stdout,selectors.EVENT_READ);sent=False;buf=b''
   try:
    while time.monotonic()<limit and pr.poll() is None:
     if not sel.select(1):continue
     data=os.read(pr.stdout.fileno(),65536)
     if not data:break
     log.write(data);buf=(buf+data)[-32768:]
     if not sent and re.search(rb'(?:^|[\r\n])(?:starry:[^\r\n]*#|#)\s*$',buf):
      pr.stdin.write(f'/shared-mm {mode}; echo FILE_DOMAIN_MEMORY_RC=$?\n'.encode());sent=True
     if re.search(rb'\nFILE_DOMAIN_MEMORY_RC=\d+\r?\n',buf):break
   finally:
    if pr.poll() is None:
     pr.terminate()
     try:pr.wait(timeout=7)
     except subprocess.TimeoutExpired:os.killpg(pr.pid,signal.SIGKILL);pr.wait()
    pr.stdout.close();pr.stdin.close()
  lines=(out/'console.log').read_text(errors='replace').splitlines()
  want=sum(1+i%251 for i in range(256)) if mode=='many' else 256
  assert lines.count(f'FILE_DOMAIN_MEMORY_PASS mode={mode} files=256 checksum={want}')==lines.count('FILE_DOMAIN_MEMORY_RC=0')==1,lines[-4:]
  stage={}
  for l in lines:
   if l.startswith('FILE_DOMAIN_USAGE '):
    key=re.search(r'stage=(\w+)',l)[1];stage[key]=dict(free_kb=int(re.search(r'free_kb=(\d+)',l)[1]),usage=l.split('UsageStats',1)[1])
  assert list(stage)==['initial','warm','mapped','resident','unmapped','released']
  r.save(out/'result.json',{'mode':mode,'round':rd,'stages':stage,'console_sha256':r.sha(out/'console.log')});print(out.name,stage['resident'],flush=True)
