#!/usr/bin/env python3
import hashlib,json,os,sys
from pathlib import Path
qemu=Path.home()/'opt/qemu-10.0.2-stlbps/bin/qemu-system-riscv64'
sha=lambda p:hashlib.sha256(Path(p).read_bytes()).hexdigest()
digest=sha(qemu)
assert digest=='fd06fc48621ee070a0ab32425c636616a3da7e5e2c875012f3b02ab57a694704'
args=sys.argv[1:]
if '-machine' in args:
 assert args[args.index('-smp')+1]=='4'
 assert args[args.index('-cpu')+1]=='rv64,svvptc=on'
 assert not set(args).intersection(['-plugin','-gdb','-icount'])
 assert any('snapshot=on' in arg and 'rootfs' in arg for arg in args)
 inputs={flag:dict(path=args[args.index(flag)+1],sha256=sha(args[args.index(flag)+1])) for flag in ['-kernel','-initrd'] if flag in args}
 Path(os.environ['MM_KTEST_QEMU_AUDIT']).write_text(json.dumps(dict(qemu=str(qemu),sha256=digest,args=args,inputs=inputs),indent=2)+'\n')
os.execv(str(qemu),[str(qemu),*args])
