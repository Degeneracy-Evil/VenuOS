import hashlib
import json
from pathlib import Path
import subprocess

root=Path('/home/wzy/Venuos')
out=Path(__file__).resolve().parent
libs=out/'user-libraries'
image=out/'ifunc-rootfs-v2.img'
assert not image.exists()
subprocess.run(['cp','--reflink=auto','--sparse=always','/home/wzy/sdcard-rv-pub.img',str(image)],check=True)
with (out/'ifunc-fsck-v2.log').open('w') as log:
    checked=subprocess.run(['e2fsck','-fy',str(image)],stdout=log,stderr=subprocess.STDOUT)
    assert checked.returncode in (0,1), checked.returncode
commands=[]
for kind in ('fast','generic'):
    commands += [f'mkdir /venuos-ifunc-{kind}',f'write {libs}/libc-{kind}.so.6 /venuos-ifunc-{kind}/libc.so.6']
commands += [f'write {libs}/probe /venuos-user-capabilities','sif /venuos-user-capabilities mode 0100755']
batch=out/'ifunc-debugfs-v2.commands'
batch.write_text('\n'.join(commands)+'\n')
result=subprocess.run(['debugfs','-w','-f',str(batch),str(image)],capture_output=True,text=True,check=True)
(out/'ifunc-debugfs-v2.log').write_text(result.stdout+result.stderr)
for kind in ('fast','generic'):
    target=libs/f'readback-{kind}.so.6'
    subprocess.run(['debugfs','-R',f'dump /venuos-ifunc-{kind}/libc.so.6 {target}',str(image)],capture_output=True,check=True)
    assert target.read_bytes()==(libs/f'libc-{kind}.so.6').read_bytes()
original=(libs/'libc.so.6').read_bytes()
patches={}
for kind in ('fast','generic'):
    patched=(libs/f'libc-{kind}.so.6').read_bytes()
    differences=[i for i,(a,b) in enumerate(zip(original,patched)) if a!=b]
    assert len(original)==len(patched) and differences and all(0x7e760<=i<0x7e764 for i in differences)
    patches[kind]=dict(changed_bytes=differences,word=patched[0x7e760:0x7e764].hex(),sha256=hashlib.sha256(patched).hexdigest())
with image.open('rb') as source: digest=hashlib.file_digest(source,'sha256').hexdigest()
(out/'ifunc-input.json').write_text(json.dumps(dict(image=str(image),sha256=digest,patches=patches,original_libc_sha256=hashlib.sha256(original).hexdigest(),branch_pc='0x7e760',generic_offset='0x83bf6',fast_offset='0x83c90'),indent=2)+'\n')
print('prepared',image,digest)
