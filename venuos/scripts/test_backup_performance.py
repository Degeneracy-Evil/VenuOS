#!/usr/bin/env python3
"""Exercise evidence retention against a real local Git remote."""
import gzip
import hashlib
import importlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

backup = importlib.import_module('backup-performance')


class BackupTests(unittest.TestCase):
    def test_snapshots_keep_evidence_and_remove_rebuildable_payloads(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source, archive, remote = (root / name for name in ('source', 'archive', 'remote'))
            for repo in (source, archive):
                subprocess.run(['git', 'init', '-q', '-b', backup.BRANCH, str(repo)], check=True)
                backup.git(repo, 'config', 'user.name', 'Backup Test')
                backup.git(repo, 'config', 'user.email', 'backup@example.test')
            subprocess.run(['git', 'init', '-q', '--bare', str(remote)], check=True)
            backup.git(archive, 'remote', 'add', 'origin', str(remote))
            (source / 'README').write_text('source revision\n')
            backup.git(source, 'add', '.')
            backup.git(source, 'commit', '-qm', 'source')
            logs = source / 'venuos/logs/sample'
            logs.mkdir(parents=True)
            inputs = {
                'assets/la64/starryos': b'rebuildable ELF',
                'assets/la64/starryos.bin': b'rebuildable kernel',
                'assets/la64/BOOTLOONGARCH64.EFI': b'rebuildable EFI',
                'assets/la64/initramfs.cpio': b'rebuildable initramfs',
                'assets/la64/code.fd': b'downloadable firmware',
                'disk.img.gz': gzip.compress(b'downloadable disk'),
                'disk.qcow2': b'rebuildable disk overlay',
                'console.log': b'unique measurement\n',
                'qperf.bin': b'unique raw samples',
                'events.gz': gzip.compress(b'unique compressed samples'),
                'source-untracked.tar.bin': b'unique source archive',
                'assets/la64/starryos.axbt': b'original address map',
            }
            excluded = set(list(inputs)[:7])
            for name, data in inputs.items():
                destination = logs / name
                destination.parent.mkdir(parents=True, exist_ok=True)
                destination.write_bytes(data)
            # An earlier policy stored this boot asset and its content-addressed payload.
            old = archive / 'logs/sample/assets/la64/BOOTLOONGARCH64.EFI'
            old.parent.mkdir(parents=True)
            old.write_bytes(inputs['assets/la64/BOOTLOONGARCH64.EFI'])
            stale = archive / 'objects' / ('0' * 64) / '0000.gzpart'
            stale.parent.mkdir(parents=True)
            stale.write_bytes(gzip.compress(b'old boot asset'))
            backup.git(archive, 'add', '.')
            backup.git(archive, 'commit', '-qm', 'old backup policy')

            class IsolatedPath(type(Path())):
                def glob(self, pattern):
                    return iter(()) if str(self) == '/tmp' else super().glob(pattern)

            with patch.object(backup, 'ROOT', source), patch.object(backup, 'Path', IsolatedPath):
                result = backup.snapshot(archive)
            manifest = json.loads((archive / 'inventory.json').read_text())
            for name, expected in inputs.items():
                relative = 'logs/sample/' + name
                if name in excluded:
                    self.assertNotIn(relative, manifest['files'])
                    self.assertFalse((archive / relative).exists())
                    continue
                entry = manifest['files'][relative]
                if entry['encoding'] == 'plain':
                    actual = (archive / entry['file']).read_bytes()
                else:
                    actual = gzip.decompress(b''.join((archive / part).read_bytes()
                                                     for part in entry['parts']))
                self.assertEqual(actual, expected)
                self.assertEqual(entry['sha256'], hashlib.sha256(expected).hexdigest())
            self.assertFalse(stale.exists())
            omitted = {entry['path']: entry for key in
                       ('excluded_disk_images', 'excluded_rebuildable_assets')
                       for entry in manifest[key]}
            self.assertEqual(set(omitted), {'logs/sample/' + name for name in excluded})
            self.assertEqual(omitted['logs/sample/assets/la64/starryos']['sha256'],
                             hashlib.sha256(inputs['assets/la64/starryos']).hexdigest())
            self.assertEqual(result['commit'], backup.git(remote, 'rev-parse', backup.BRANCH))

            # Restoring a removed source with its original timestamp must also restore its payload.
            raw = logs / 'qperf.bin'
            original_stamp = raw.stat()
            entry = manifest['files']['logs/sample/qperf.bin']
            raw.unlink()
            with patch.object(backup, 'ROOT', source), patch.object(backup, 'Path', IsolatedPath):
                backup.snapshot(archive)
                self.assertFalse((archive / entry['parts'][0]).exists())
                raw.write_bytes(inputs['qperf.bin'])
                os.utime(raw, ns=(original_stamp.st_atime_ns, original_stamp.st_mtime_ns))
                result = backup.snapshot(archive)
            restored = gzip.decompress(b''.join((archive / part).read_bytes()
                                                for part in entry['parts']))
            self.assertEqual(restored, inputs['qperf.bin'])
            self.assertEqual(result['commit'], backup.git(remote, 'rev-parse', backup.BRANCH))


if __name__ == '__main__':
    unittest.main()
