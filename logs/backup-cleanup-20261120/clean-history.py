#!/usr/bin/env python3
"""Prepare and audit a filtered backup clone without publishing or changing the original."""
import gzip
import hashlib
import importlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path('/home/wzy/Venuos')
OLD = Path('/home/wzy/venuos-performance-backup')
NEW = Path('/home/wzy/venuos-performance-backup-clean')
OUT = ROOT / 'venuos/logs/backup-cleanup-20261120'
sys.path.insert(0, str(ROOT / 'venuos/scripts'))
sys.path.insert(0, '/tmp/venuos-backup-cleanup-tools')
policy = importlib.import_module('backup-performance')
import git_filter_repo


def git(repo, *args):
    return subprocess.check_output(['git', '-C', str(repo), *args])


def inventory_objects(repo):
    rows = git(repo, 'rev-list', '--objects', 'HEAD').splitlines()
    return rows, {row.split(b' ', 1)[0] for row in rows if row.endswith(b' inventory.json')}


def read_blobs(repo, identifiers):
    process = subprocess.Popen(['git', '-C', str(repo), 'cat-file', '--batch'],
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    try:
        for identifier in identifiers:
            process.stdin.write(identifier + b'\n')
            process.stdin.flush()
            header = process.stdout.readline().split()
            assert header[1] == b'blob', header
            data = process.stdout.read(int(header[2]))
            assert process.stdout.read(1) == b'\n'
            yield identifier, data
    finally:
        process.stdin.close()
        process.stdout.close()
        assert process.wait() == 0


def clean_inventory(value):
    omitted = {entry['path']: entry for entry in value.get('excluded_rebuildable_assets', [])}
    disks = {entry['path']: entry for entry in value.get('excluded_disk_images', [])}
    for name, entry in list(value['files'].items()):
        reason = policy.excluded_asset_reason(name)
        if reason:
            item = dict(path=name, bytes=entry['bytes'], sha256=entry['sha256'], reason=reason)
            (disks if reason.startswith('disk image;') else omitted)[name] = item
            del value['files'][name]
    value['excluded_rebuildable_assets'] = list(omitted.values())
    value['excluded_disk_images'] = list(disks.values())
    return value


def prepare():
    resume = '--resume' in sys.argv
    assert NEW.exists() if resume else not NEW.exists(), 'unexpected cleanup directory state'
    assert not git(OLD, 'status', '--porcelain').strip(), 'original backup must be clean'
    old_head = git(OLD, 'rev-parse', 'HEAD').decode().strip()
    rows, inventory_ids = inventory_objects(OLD)
    inventories = {}
    kept_hashes = set()
    excluded_hashes = set()
    for identifier, data in read_blobs(OLD, inventory_ids):
        original = json.loads(data)
        for name, entry in original['files'].items():
            (excluded_hashes if policy.excluded_asset_reason(name) else kept_hashes).add(entry['sha256'])
        inventories[identifier] = clean_inventory(original)

    def keep_path(name):
        if name.startswith('objects/'):
            return name.split('/')[1] in kept_hashes
        return policy.excluded_asset_reason(name) is None

    types = subprocess.check_output(['git', '-C', str(OLD), 'cat-file',
                                     '--batch-check=%(objectname) %(objecttype)'],
                                    input=b'\n'.join(row.split(b' ', 1)[0] for row in rows) + b'\n')
    blob_ids = {line.split()[0] for line in types.splitlines() if line.endswith(b' blob')}
    expected_blobs = {row.split(b' ', 1)[0] for row in rows if b' ' in row
                      and row.split(b' ', 1)[0] in blob_ids
                      and row.split(b' ', 1)[1] != b'inventory.json'
                      and keep_path(row.split(b' ', 1)[1].decode())}

    if not resume:
        subprocess.run(['git', 'clone', '--quiet', '--shared', '--single-branch', '--branch',
                        policy.BRANCH, str(OLD), str(NEW)], check=True)
        policy.git(NEW, 'config', 'pack.threads', '1')
    os.chdir(NEW)

    def filename_callback(name):
        return name if keep_path(name.decode()) else None

    def blob_callback(blob, metadata):
        if blob.original_id in inventories:
            blob.data = (json.dumps(inventories[blob.original_id], indent=2) + '\n').encode()

    if not resume:
        args = git_filter_repo.FilteringOptions.parse_args(
            ['--force', '--prune-empty', 'never', '--replace-refs', 'delete-no-add'])
        git_filter_repo.RepoFilter(args, filename_callback=filename_callback,
                                   blob_callback=blob_callback).run()
    else:
        mapping = NEW / '.git/filter-repo/commit-map'
        assert mapping.exists(), 'resume requires a completed filter operation'
        assert len(mapping.read_text().splitlines()) - 1 == int(
            git(OLD, 'rev-list', '--count', 'HEAD')), 'incomplete history rewrite'
    alternate = NEW / '.git/objects/info/alternates'
    if alternate.exists():
        # The source repository remains untouched. Copy only surviving reachable objects.
        subprocess.run(['git', 'repack', '-a', '-d'], cwd=NEW, check=True)
        previous = alternate.read_bytes()
        alternate.unlink()
        check = subprocess.run(['git', 'fsck', '--full', '--no-reflogs'], cwd=NEW,
                               capture_output=True)
        if check.returncode:
            alternate.write_bytes(previous)
            raise RuntimeError(check.stderr.decode())

    new_rows, new_inventory_ids = inventory_objects(NEW)
    available_blobs = {row.split(b' ', 1)[0] for row in new_rows}
    assert expected_blobs <= available_blobs, 'retained historical evidence blob was lost'
    actual_inventories = [json.loads(data) for _, data in read_blobs(NEW, new_inventory_ids)]
    for value in actual_inventories:
        assert all(not policy.excluded_asset_reason(name) for name in value['files'])
    assert {json.dumps(value, sort_keys=True) for value in inventories.values()} == {
        json.dumps(value, sort_keys=True) for value in actual_inventories}

    # Verify all retained payloads in the latest snapshot against actual Git-reachable bytes.
    latest = json.loads((NEW / 'inventory.json').read_text())
    checked = set()
    for name, entry in latest['files'].items():
        if entry['sha256'] in checked:
            continue
        if entry['encoding'] == 'plain':
            data = git(NEW, 'show', 'HEAD:' + entry['file'])
        else:
            data = gzip.decompress(b''.join(git(NEW, 'show', 'HEAD:' + part)
                                           for part in entry['parts']))
        assert len(data) == entry['bytes'], name
        assert hashlib.sha256(data).hexdigest() == entry['sha256'], name
        checked.add(entry['sha256'])
    assert all(keep_path(row.split(b' ', 1)[1].decode()) for row in new_rows if b' ' in row)

    mapping = NEW / '.git/filter-repo/commit-map'
    shutil.copy2(mapping, NEW / 'history-rewrite-map.tsv')
    shutil.copy2(mapping, OUT / 'history-rewrite-map.tsv')
    report = dict(state='prepared-and-verified', original_head=old_head,
                  rewritten_head=git(NEW, 'rev-parse', 'HEAD').decode().strip(),
                  original_inventory_versions=len(inventory_ids),
                  rewritten_inventory_versions=len(new_inventory_ids),
                  preserved_historical_blob_ids=len(expected_blobs),
                  latest_retained_files=len(latest['files']), latest_distinct_payloads=len(checked),
                  excluded_distinct_asset_hashes=len(excluded_hashes - kept_hashes),
                  latest_excluded_assets=len(latest['excluded_rebuildable_assets']),
                  git_filter_repo_version='2.47.0',
                  new_objects_independent=not alternate.exists(),
                  original_git_size=git(OLD, 'count-objects', '-vH').decode(),
                  cleaned_git_size=git(NEW, 'count-objects', '-vH').decode())
    (OUT / 'prepared-cleanup-report.json').write_text(json.dumps(report, indent=2) + '\n')
    shutil.copy2(OUT / 'prepared-cleanup-report.json', NEW / 'cleanup-report.json')
    shutil.copy2(ROOT / 'venuos/scripts/backup-performance.py', NEW / 'backup-performance.py')
    (NEW / 'RESTORE.txt').write_text(
        'Evidence backup after boot-asset history cleanup.\n'
        'Use inventory.json to recover logs, raw samples, symbol maps and source snapshots.\n'
        'Concatenate binary parts, gzip-decompress, then check recorded length and SHA-256.\n'
        'Disk images, kernel ELF/boot images, EFI, initramfs and firmware are not stored.\n'
        'Their hashes and reconstruction inputs remain in manifests and excluded_rebuildable_assets.\n'
        'Rebuild from the recorded source commit, source patches and build config using cargo xtask.\n'
        'Firmware is available through cargo xtask ovmf; official input identities are in ENVIRONMENT.md.\n'
        'Rebuilt files need not be byte-identical. Freeze fresh controls if the hashes differ.\n'
        'Old backup commit references are mapped by history-rewrite-map.tsv.\n')
    for field in ('user.name', 'user.email'):
        policy.git(NEW, 'config', field, policy.git(OLD, 'config', field))
    policy.git(NEW, 'add', '.')
    policy.git(NEW, 'commit', '-m', 'data: remove rebuildable boot assets from backup history')
    print(json.dumps(report, indent=2), flush=True)


if __name__ == '__main__':
    prepare()
