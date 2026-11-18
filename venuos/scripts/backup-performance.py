#!/usr/bin/env python3
"""Snapshot measurement evidence to a separate Git branch on a diskless host."""
import argparse
import fcntl
import gzip
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import time

ROOT = Path(__file__).resolve().parents[2]
BRANCH = 'backup/performance-20261117'
BINARY = {'.gz', '.bin', '.EFI', '.fd', '.cpio', '.axbt', '.axks'}
TEXT = {'.log', '.txt', '.tsv', '.csv', '.json', '.toml', '.patch', '.svg', '.folded',
        '.out', '.stdout', '.md', '.py', '.sh', '.sha256'}


def git(repo, *args):
    return subprocess.check_output(['git', '-C', str(repo), *args], text=True).strip()


def save(path, value):
    temp = path.with_suffix('.tmp')
    temp.write_text(json.dumps(value, indent=2) + '\n')
    temp.replace(path)


def snapshot(repo):
    entries = {}
    excluded = []
    cache_path = repo / '.git/source-cache.json'
    cache = json.loads(cache_path.read_text()) if cache_path.exists() else {}
    sources = [(p, Path('logs') / p.relative_to(ROOT / 'venuos/logs'))
               for p in (ROOT / 'venuos/logs').rglob('*')]
    sources += [(p, Path('validation') / p.name) for p in Path('/tmp').glob('venuos-*.log')]
    sources += [(p, Path('supervisors') / p.name) for p in Path('/tmp').glob('venuos-*profile*.py')]
    for arch in ('riscv64gc-unknown-linux-musl', 'loongarch64-unknown-linux-musl'):
        p = ROOT / 'venuos/probes/syscalls/target' / arch / 'release/venuos-profile'
        sources.append((p, Path('probes') / arch / p.name))
    for source, relative in sources:
        if source.is_symlink() or not source.is_file():
            continue
        if source.suffix == '.img':
            excluded.append({'path': str(relative), 'bytes': source.stat().st_size,
                             'reason': 'disk image; see input manifests and reconstruction scripts'})
            continue
        binary = source.suffix in BINARY or source.name in ('starryos', 'venuos-profile')
        if not binary and source.suffix not in TEXT:
            continue
        stat = source.stat()
        # Large text logs need the same bounded Git objects as binaries.
        binary = binary or stat.st_size > 16 * 1024**2
        if binary:
            previous_plain = repo / relative
            if previous_plain.exists():
                previous_plain.unlink()
        key = str(source)
        stamp = [stat.st_size, stat.st_mtime_ns]
        cached = cache.get(key)
        if binary and cached and cached['stamp'] == stamp:
            entries[str(relative)] = cached['entry']
            continue
        # Read a bounded prefix so live logs have a well-defined checkpoint.
        with source.open('rb') as stream:
            data = stream.read(stat.st_size)
        digest = hashlib.sha256(data).hexdigest()
        entry = {'sha256': digest, 'bytes': len(data)}
        if binary:
            folder = repo / 'objects' / digest
            folder.mkdir(parents=True, exist_ok=True)
            packed = gzip.compress(data, compresslevel=1, mtime=0)
            parts = []
            for index, offset in enumerate(range(0, len(packed), 40 * 1024**2)):
                part = folder / f'{index:04d}.gzpart'
                if not part.exists():
                    part.write_bytes(packed[offset:offset + 40 * 1024**2])
                parts.append(str(part.relative_to(repo)))
            entry.update(encoding='concatenated-gzip-parts', parts=parts)
            cache[key] = {'stamp': stamp, 'entry': entry}
        else:
            destination = repo / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_bytes(data)
            entry.update(encoding='plain', file=str(relative))
        entries[str(relative)] = entry
    save(cache_path, cache)
    save(repo / 'inventory.json', {'captured_at': time.strftime('%Y-%m-%dT%H:%M:%S%z'),
                                  'code_commit': git(ROOT, 'rev-parse', 'HEAD'),
                                  'files': entries, 'excluded_disk_images': excluded,
                                  'live_snapshot': 'Files are captured sequentially. Running rounds are partial; consult status/results.'})
    shutil.copy2(__file__, repo / 'backup-performance.py')
    (repo / 'RESTORE.txt').write_text(
        'Measurement backup; clone this branch independently from the source checkout.\n'
        'Plain evidence is under logs/, validation/, supervisors/.\n'
        'Binaries and large text logs are deduplicated by uncompressed SHA-256. For each inventory entry,\n'
        'concatenate parts in listed order, gzip-decompress, and verify bytes and SHA-256.\n'
        'Raw disk images are excluded. Original image hashes and paths are in manifests.\n'
        'Recreate prepared disks using the source commit buildstorm-profile.py prepare command.\n'
        'Rebuilt disks need not have byte-identical filesystem metadata; freeze new controls.\n'
        'Live snapshots are partial, not completed-run evidence. No credentials are included.\n')
    git(repo, 'add', '.')
    git(repo, 'commit', '-m', 'data: checkpoint BuildStorm measurements')
    git(repo, 'push', 'origin', f'HEAD:refs/heads/{BRANCH}')
    local = git(repo, 'rev-parse', 'HEAD')
    remote = git(repo, 'ls-remote', 'origin', f'refs/heads/{BRANCH}').split()[0]
    if local != remote:
        raise RuntimeError('remote checkpoint does not match local commit')
    return {'state': 'uploaded', 'commit': local, 'branch': BRANCH, 'files': len(entries),
            'captured_at': time.strftime('%Y-%m-%dT%H:%M:%S%z')}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--repository', type=Path, required=True)
    parser.add_argument('--interval', type=int, default=0, help='seconds; zero takes one snapshot')
    args = parser.parse_args()
    if args.interval and args.interval < 60:
        parser.error('periodic snapshots must be at least 60 seconds apart')
    repo = args.repository.resolve()
    repo.mkdir(parents=True, exist_ok=True)
    with (repo.parent / (repo.name + '.lock')).open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if not (repo / '.git').exists():
            # Never replace an existing remote backup history.
            remote = git(ROOT, 'remote', 'get-url', 'origin')
            existing = git(ROOT, 'ls-remote', 'origin', f'refs/heads/{BRANCH}')
            if existing:
                subprocess.run(['git', 'clone', '--single-branch', '--branch', BRANCH, remote, str(repo)], check=True)
            else:
                git(repo, 'init', '-b', BRANCH)
                git(repo, 'remote', 'add', 'origin', remote)
            for field in ('user.name', 'user.email'):
                git(repo, 'config', field, git(ROOT, 'config', field))
            git(repo, 'config', 'pack.threads', '1')
        while True:
            try:
                state = snapshot(repo)
                save(repo / '.git/upload-status.json', state)
                print(json.dumps(state), flush=True)
            except Exception as error:
                save(repo / '.git/upload-status.json', {'state': 'failed', 'error': str(error),
                                                       'failed_at': time.strftime('%Y-%m-%dT%H:%M:%S%z')})
                if not args.interval:
                    raise
                print(f'Backup failed; retry in {args.interval}s: {error}', flush=True)
            if not args.interval:
                break
            time.sleep(args.interval)


if __name__ == '__main__':
    main()
