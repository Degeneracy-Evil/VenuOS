"""Extract the relocatable instructions of the frozen release memset, with its named size."""
import argparse, subprocess, struct, hashlib, json
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('elf',type=Path);p.add_argument('out',type=Path);a=p.parse_args()
data=a.elf.read_bytes()
nm=subprocess.check_output(['nm','-S','--defined-only',str(a.elf)],text=True)
names=[row.split() for row in nm.splitlines() if row.endswith(' memset')]
assert len(names)==1
va=int(names[0][0],16);length=int(names[0][1],16)
ph=struct.unpack_from('<Q',data,32)[0];sz,n=struct.unpack_from('<HH',data,54)
for i in range(n):
 t,flags,off,vaddr,_phys,filesz,memsz,align=struct.unpack_from('<IIQQQQQQ',data,ph+i*sz)
 if t==1 and flags & 1 and vaddr<=va and va+length<=vaddr+filesz:
  i=off+va-vaddr;break
else: raise ValueError('no executable load range')
code=data[i:i+length]
# The frozen code is self-contained; all its branches are PC-relative/local, with one ret.
assert hashlib.sha256(data).hexdigest()=='de22e8709bcc61efdcdaff285f496722ec5637e24d337c8ee9154d0b8aff6a26'
assert va==0xffffffff80006b70 and len(code)==118 and code[-2:]==b'\x82\x80'
a.out.mkdir(exist_ok=True,parents=True);(a.out/'memset.bin').write_bytes(code)
print(json.dumps({'elf_sha256':hashlib.sha256(data).hexdigest(),'start':hex(va),'len':length,'code_sha256':hashlib.sha256(code).hexdigest()}))
