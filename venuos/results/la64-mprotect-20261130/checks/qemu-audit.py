#!/usr/bin/env python3
import hashlib,json,os,sys
from pathlib import Path
qemu=Path.home()/'opt/qemu-10.0.2-stlbps/bin/qemu-system-loongarch64'
digest=hashlib.sha256(qemu.read_bytes()).hexdigest()
assert digest=='7c5de24013ee5c62357fb316648a33020e2df3bcfc4cea1622c6d9da4826ffc4'
args=sys.argv[1:]
if '-machine' in args:
 assert args[args.index('-smp')+1]=='4'
 assert not set(args).intersection(['-plugin','-gdb','-icount'])
 assert any('snapshot=on' in arg and 'rootfs' in arg for arg in args)
 Path(os.environ['MM_KTEST_QEMU_AUDIT']).write_text(json.dumps(dict(qemu=str(qemu),sha256=digest,args=args),indent=2)+'\n')
os.execv(str(qemu),[str(qemu),*args])
