#!/usr/bin/env python3
"""Verify a fresh remote clone after the image-free backup snapshot."""
import gzip
import hashlib
import importlib
import json
from pathlib import Path
import subprocess
import sys

ROOT = Path('/home/wzy/Venuos')
CLONE = Path('/tmp/venuos-backup-remote-clean-20261120')
OUT = ROOT / 'venuos/logs/backup-cleanup-20261120'
sys.path.insert(0, str(ROOT / 'venuos/scripts'))
policy = importlib.import_module('backup-performance')


def git(*args):
    return subprocess.check_output(['git', '-C', str(CLONE), *args])


head = git('rev-parse', 'HEAD').decode().strip()
remote = git('ls-remote', 'origin', 'refs/heads/' + policy.BRANCH).decode().split()[0]
assert head == remote, 'remote advanced while cloning; repeat verification at a stable checkpoint'
git('merge-base', '--is-ancestor', '1c02077', 'HEAD')
git('fsck', '--full', '--no-reflogs')
manifest = json.loads(git('show', 'HEAD:inventory.json'))
tree = {}
for row in git('ls-tree', '-r', 'HEAD').splitlines():
    meta, name = row.split(b'\t', 1)
    tree[name.decode()] = meta.split()[2].decode()
assert all(not policy.excluded_asset_reason(name) for name in tree)
assert all(not policy.excluded_asset_reason(name) for name in manifest['files'])
checked = {}
hashes = set()
for name, entry in manifest['files'].items():
    references = [entry['file']] if entry['encoding'] == 'plain' else entry['parts']
    blob_ids = tuple(tree[reference] for reference in references)
    identity = (entry['encoding'], blob_ids)
    if identity not in checked:
        data = b''.join(git('cat-file', 'blob', blob) for blob in blob_ids)
        if entry['encoding'] != 'plain':
            data = gzip.decompress(data)
        checked[identity] = (len(data), hashlib.sha256(data).hexdigest())
    assert checked[identity] == (entry['bytes'], entry['sha256']), name
    hashes.add(entry['sha256'])
report = dict(state='verified', remote_commit=head, branch=policy.BRANCH,
              retained_files=len(manifest['files']), distinct_payloads=len(hashes),
              checked_storage_references=len(checked),
              omitted_rebuildable_assets=len(manifest['excluded_rebuildable_assets']),
              omitted_disks=len(manifest['excluded_disk_images']),
              git_fsck_passed=True, image_free_snapshot=True,
              fresh_clone_git_bytes=int(subprocess.check_output(['du', '-sb', str(CLONE / '.git')]).split()[0]),
              git_objects=git('count-objects', '-vH').decode(),
              old_commit_mapping_present='history-rewrite-map.tsv' in tree)
(OUT / 'final-remote-verification.json').write_text(json.dumps(report, indent=2) + '\n')
print(json.dumps(report, indent=2))
