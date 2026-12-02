"""Capture or restore exact changes against a user-supplied frozen EXT4 image."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import zlib
CHUNK=1024*1024
BLOCK=4096
HEADER=struct.Struct('<QH')
def file_hash(p):
 with p.open('rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
def freeze(base,source,delta,index):
 bsum=hashlib.sha256();ssum=hashlib.sha256();nb=0
 with base.open('rb') as b,source.open('rb') as s,delta.open('xb') as w:
  i=0
  while a:=b.read(CHUNK):
   data=s.read(len(a));assert len(a)==len(data);bsum.update(a);ssum.update(data)
   if a!=data:
    for k in range(0,len(a),BLOCK):
     x,y=a[k:k+BLOCK],data[k:k+BLOCK]
     if x!=y:
      diff=bytes(i^j for i,j in zip(x,y));z=zlib.compress(diff,6)
      w.write(HEADER.pack(i+k,len(z)));w.write(z);nb+=1
   i+=len(a)
  assert not s.read(1)
 info={'format':'ascending changed 4096-byte blocks, little-endian u64 byte offset/u16 compressed bytes then zlib(original xor final)','base_sha256':bsum.hexdigest(),'result_sha256':ssum.hexdigest(),'size':source.stat().st_size,'blocks':nb,'delta_sha256':file_hash(delta)}
 index.write_text(json.dumps(info,indent=2)+'\n')
def restore(base,dest,delta,index):
 info=json.loads(index.read_text());assert file_hash(delta)==info['delta_sha256'] and file_hash(base)==info['base_sha256']
 assert not dest.exists()
 import subprocess
 subprocess.run(['cp','--reflink=auto','--sparse=always',base,dest],check=True)
 with dest.open('r+b') as w,delta.open('rb') as f:
  prev=-1
  for _ in range(info['blocks']):
   off,n=HEADER.unpack(f.read(HEADER.size));z=zlib.decompress(f.read(n));assert prev<off and off%BLOCK==0 and off+len(z)<=info['size'] and len(z)==BLOCK;prev=off
   w.seek(off);x=w.read(len(z));w.seek(off);w.write(bytes(i^j for i,j in zip(x,z)))
  assert not f.read(1)
 assert file_hash(dest)==info['result_sha256']
if __name__=='__main__':
 p=argparse.ArgumentParser();p.add_argument('op',choices=['freeze','restore'])
 for name in ['base','image','delta','index']:p.add_argument(name,type=Path)
 a=p.parse_args();(freeze if a.op=='freeze' else restore)(a.base,a.image,a.delta,a.index)
