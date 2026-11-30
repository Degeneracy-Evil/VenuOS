#!/usr/bin/env python3
"""Archive small immutable evidence; keep large images and kernels local."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import shutil
import subprocess

HERE=Path(__file__).resolve().parent;ROOT=HERE.parents[2]
parser=argparse.ArgumentParser(description=__doc__)
parser.add_argument('--output',type=Path,required=True)
parser.add_argument('--destination',type=Path,required=True)
args=parser.parse_args();source=args.output.resolve();dest=args.destination.resolve()
read=lambda p:json.loads(p.read_text());sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
assert read(source/'matrix-default.json')['state']=='complete'
if (source/'nohuge-rv64.json').exists():assert read(source/'nohuge-rv64.json')['state']=='complete'
assert read(source/'final-audit.json')['passed']
assert (source/'summary-default.json').is_file()
dest.mkdir(parents=True)

def copy(p,target):
 q=dest/target;q.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(p,q)

def small_files(directory,target):
 for p in sorted(directory.iterdir()):
  if p.is_file() and not p.is_symlink() and p.suffix in ('.json','.log','.py','.c','.toml','.commands','.txt','.patch'):
   copy(p,Path(target)/p.name)

small_files(source,'checks')
for directory in sorted(source.iterdir()):
 if directory.is_dir() and (directory/'command.json').is_file():
  small_files(directory,Path('runs')/directory.name)
small_files(source/'candidate-la64',Path('inputs')/'venuos-la64')
prepared=read(source/'prepared.json')
for arch in ['rv64','la64']:
 for system in ['venuos','linux']:
  info=prepared['inputs'][arch][system]
  copy(Path(info['directory'])/'manifest.json',Path('inputs')/(arch+'-'+system+'-manifest.json'))
for arch,name in [('rv64','build-riscv64-qemu-fork-defer-flush.toml'),('la64','build-loongarch64-qemu-heap-prefault.toml')]:
 copy(ROOT/'venuos/configs'/name,Path('inputs')/name)
for p in sorted(HERE.iterdir()):
 if p.suffix in ('.py','.c'):copy(p,Path('source')/p.name)
copy(source/'summary-default.json','summary.json')
copy(source/'table-default.md','table.md')
if (source/'policy-summary.json').is_file():copy(source/'policy-summary.json','policy-summary.json')
for name in ['ratios.svg']:
 if (source/name).is_file():copy(source/name,name)
manifest=dict(source_commit_before_benchmark_changes=subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT,text=True).strip(),benchmark_sources={str(p.relative_to(ROOT)):sha(p) for p in sorted(HERE.iterdir()) if p.suffix in ('.py','.c')},scope='Only CPU/MM userspace diagnostics and launch adapters changed. Large frozen kernels, firmware, official/private images and probe binaries remain local; byte hashes and build provenance are archived. All completed samples retained, including the explicitly resumed valid prefix; superseded in-process-affinity and failed calibrations are separate.')
(dest/'sources.json').write_text(json.dumps(manifest,indent=2)+'\n')
compressed={}
for p in sorted(dest.rglob('*')):
 if p.is_file() and p.suffix in ('.log','.txt','.patch'):
  data=p.read_bytes();q=p.with_name(p.name+'.gz');q.write_bytes(gzip.compress(data,mtime=0));compressed[str(p.relative_to(dest))]=dict(path=str(q.relative_to(dest)),decoded_sha256=hashlib.sha256(data).hexdigest(),decoded_bytes=len(data));p.unlink()
(dest/'compression-index.json').write_text(json.dumps(compressed,indent=2)+'\n')
checks={str(p.relative_to(dest)):sha(p) for p in sorted(dest.rglob('*')) if p.is_file() and p.name!='sha256.json'}
(dest/'sha256.json').write_text(json.dumps(checks,indent=2)+'\n');print('ARCHIVED',len(checks),'files')
