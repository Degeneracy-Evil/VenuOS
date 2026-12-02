import bisect
import importlib.util
import json
import os
from pathlib import Path
import signal
import socket
import struct
import subprocess
import sys
import time
d=Path(__file__).resolve().parent
spec=importlib.util.spec_from_file_location('runner',d/'runner.py')
runner=importlib.util.module_from_spec(spec);spec.loader.exec_module(runner)
runner.plan.bind('120-147',1)
out=d/'moss-boot-trace'
out.mkdir(exist_ok=False)
elf=d/'MossOS/target/riscv64gc-unknown-none-elf/release/starryos'
nm=Path.home()/'opt/riscv64-linux-musl-cross/bin/riscv64-linux-musl-nm'
symbols=[]
for line in subprocess.check_output([nm,'-nC',elf],text=True).splitlines():
 fields=line.split(None,2)
 if len(fields)==3 and fields[1] in 'tT':symbols.append((int(fields[0],16),fields[2]))
syms=sorted(symbols);addrs=[a for a,s in syms]
symbol=lambda v: syms[bisect.bisect_right(addrs,v)-1][1] if addrs[0]<=v<=addrs[-1] else None
bp=next(a for a,s in syms if s=='core::option::expect_failed')
import shlex
cmd=shlex.split((d/'moss-1/cmd.txt').read_text())
cmd=cmd[cmd.index('--')+1:]
sp='/tmp/moss-rsp-'+str(os.getpid())
cmd+=['-S','-gdb','unix:'+sp+',server=on,wait=off']
log=(out/'console.log').open('wb')
p=subprocess.Popen(cmd,stdin=subprocess.DEVNULL,stdout=log,stderr=subprocess.STDOUT,start_new_session=True)
try:
 sk=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM)
 sk.settimeout(18)
 for i in range(600):
  if Path(sp).exists():break
  time.sleep(.02)
 sk.connect(sp)
 def one():
  b=sk.recv(1)
  if not b:raise EOFError()
  return b
 def query(s):
  raw=s.encode();sk.sendall(b'$'+raw+b'#'+f'{sum(raw)%256:02x}'.encode())
  while one()!=b'$':pass
  packet=b''
  while True:
   b=one()
   if b==b'#':break
   packet+=b
  assert int(one()+one(),16)==sum(packet)%256
  sk.sendall(b'+')
  return packet.decode()
 assert query(f'Z1,{bp:x},4')=='OK'
 stop=query('c')
 import re;print('break',stop,flush=True);thread=re.search(r'thread:([^;]+);',stop).group(1);assert query('Hg'+thread)=='OK'
 regs=struct.unpack('<33Q',bytes.fromhex(query('g'))[:264])
 mem=lambda addr,n:bytes.fromhex(query(f'm{addr:x},{n:x}'))
 pc=regs[32];assert pc==bp,(hex(pc),hex(bp),thread)
 fp=regs[8]
 chain=[(hex(pc),symbol(pc)),(hex(regs[1]),symbol(regs[1]-1))]
 for i in range(30):
  if not (regs[2]<fp<regs[2]+0x10000):break
  fp2,r=struct.unpack('<QQ',mem(fp-16,16));chain.append((hex(r),symbol(r-1)))
  if fp2<=fp:break
  fp=fp2
 stack=[(hex(a),symbol(a-1)) for (a,) in struct.iter_unpack('<Q',mem(regs[2],1024)) if symbol(a-1) is not None]
 report={'stop':stop,'thread':thread,'pc':hex(pc),'elf_sha256':runner.sha(elf),'kernel_sha256':runner.sha(d/'MossOS/kernel-rv'),'chain':chain,'stack_code_addresses_only':stack}
 runner.save(out/'stack.json',report);print(json.dumps(report,indent=2))
finally:
 os.killpg(p.pid,signal.SIGTERM);p.wait(timeout=7);log.close()
 if Path(sp).exists():os.unlink(sp)
