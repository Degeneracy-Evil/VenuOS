#!/usr/bin/env python3
"""Verify experiment evidence against objects already reachable on the remote backup branch."""
import gzip
import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import time

ROOT=Path('/home/wzy/Venuos')
OUT=ROOT/'venuos/logs/fault-around-speed-20261120'
BACKUP=Path('/home/wzy/venuos-performance-backup')
BRANCH='refs/heads/backup/performance-20261117'
spec=importlib.util.spec_from_file_location('backup',ROOT/'venuos/scripts/backup-performance.py')
backup=importlib.util.module_from_spec(spec)
spec.loader.exec_module(backup)


def git(*args):
    return subprocess.check_output(['git','-C',str(BACKUP),*args])


commit=git('ls-remote','origin',BRANCH).decode().split()[0]
inventory=json.loads(git('show',f'{commit}:inventory.json'))
verified=[]
pending=[]
for source in sorted(OUT.rglob('*')):
    if source.is_symlink() or not source.is_file() or source.name=='archive-verification.json':
        continue
    if source.suffix not in backup.BINARY|backup.TEXT and source.name not in ('starryos','venuos-profile'):
        continue
    relative='logs/'+str(source.relative_to(ROOT/'venuos/logs'))
    entry=inventory['files'].get(relative)
    with source.open('rb') as stream:
        digest=hashlib.file_digest(stream,'sha256').hexdigest()
    size=source.stat().st_size
    if entry is None or entry['sha256']!=digest or entry['bytes']!=size:
        pending.append(relative)
    else:
        verified.append((relative,entry))
if pending:
    print(json.dumps(dict(state='waiting-for-backup',remote_commit=commit,pending=pending),indent=2))
    sys.exit(3)
objects=set()
for relative,entry in verified:
    digest=entry['sha256']
    if digest in objects:
        continue
    if entry['encoding']=='plain':
        data=git('show',f"{commit}:{entry['file']}")
    else:
        data=gzip.decompress(b''.join(git('show',f'{commit}:{part}') for part in entry['parts']))
    if len(data)!=entry['bytes'] or hashlib.sha256(data).hexdigest()!=digest:
        raise RuntimeError(f'remote payload mismatch: {relative}')
    objects.add(digest)
proof=dict(state='verified',remote_commit=commit,branch=BRANCH,
    verified_at=time.strftime('%FT%T%z'),files=len(verified),distinct_payloads=len(objects),
    inventory_source_commit=inventory['code_commit'],
    evidence=[dict(path=relative,sha256=entry['sha256'],bytes=entry['bytes']) for relative,entry in verified],
    excluded='Disk images, transient lock files, Python bytecode and this verification receipt. Input image identities are preserved in manifests.')
(OUT/'archive-verification.json').write_text(json.dumps(proof,indent=2)+'\n')
print(json.dumps({k:v for k,v in proof.items() if k not in ('evidence',)},indent=2))
