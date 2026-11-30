"""Change only the system libc resolver word on journal-replayed private images."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

HERE=Path(__file__).resolve().parent
original=json.loads((HERE/'ifunc-input.json').read_text())
base=Path(original['image'])
output=HERE/'system-ifunc-input.json'
assert not output.exists()
# The exact official libc has a file-backed executable PT_LOAD with offset=VA.
text=subprocess.check_output(['debugfs','-R','stats',str(base)],text=True,stderr=subprocess.DEVNULL)
block_size=int(re.search(r'^Block size:\s+(\d+)',text,re.M)[1])
pc=0x7e760
text=subprocess.check_output(['debugfs','-R',f'bmap /lib/riscv64-linux-gnu/libc.so.6 {pc//block_size}',str(base)],text=True,stderr=subprocess.DEVNULL)
block=int(text.strip())
offset=block*block_size+pc%block_size
rows={}
for kind,word in [('fast',bytes.fromhex('6f002001')),('generic',bytes.fromhex('13000000'))]:
    image=HERE/f'system-ifunc-{kind}.img'
    assert not image.exists()
    subprocess.run(['cp','--reflink=auto','--sparse=always',str(base),str(image)],check=True)
    with image.open('r+b') as stream:
        stream.seek(offset)
        assert stream.read(4)==bytes.fromhex('6389e700')
        stream.seek(offset)
        assert stream.write(word)==4
        stream.flush()
        os.fdatasync(stream.fileno())
    readback=HERE/'user-libraries'/f'system-{kind}-readback.so.6'
    subprocess.run(['debugfs','-R',f'dump /lib/riscv64-linux-gnu/libc.so.6 {readback}',str(image)],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,check=True)
    expected=(HERE/'user-libraries'/f'libc-{kind}.so.6').read_bytes()
    assert readback.read_bytes()==expected
    # Stream comparison proves that no other disk byte changed.
    differences=[]
    with base.open('rb') as left,image.open('rb') as right:
        position=0
        while True:
            a,b=left.read(8*1024*1024),right.read(8*1024*1024)
            assert len(a)==len(b)
            if not a:break
            if a!=b:
                differences.extend(position+i for i,(x,y) in enumerate(zip(a,b)) if x!=y)
            position+=len(a)
    assert differences and all(offset<=item<offset+4 for item in differences)
    with image.open('rb') as stream:digest=hashlib.file_digest(stream,'sha256').hexdigest()
    rows[kind]=dict(image=str(image),sha256=digest,changed_disk_bytes=differences,libc_sha256=hashlib.sha256(expected).hexdigest())
output.write_text(json.dumps(dict(base=original,system_images=rows,resolver_file_offset=pc,disk_offset=offset,block_size=block_size,driver_sha256=hashlib.sha256(Path(__file__).read_bytes()).hexdigest()),indent=2)+'\n')
