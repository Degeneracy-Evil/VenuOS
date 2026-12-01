#!/usr/bin/env python3
"""Protect comparison integrity and stop-on-failure without running a workload."""

import importlib
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

ab = importlib.import_module('buildstorm-ab')


class ComparisonTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.inputs = [self.root / name for name in ('a', 'b')]
        image = self.root / 'disk'
        image.write_bytes(b'fixed disk')
        emulator = self.root / 'emulator'
        emulator.write_bytes(b'fixed emulator')
        for index, directory in enumerate(self.inputs):
            kernel = directory / 'assets/la64/starryos'
            kernel.parent.mkdir(parents=True)
            kernel.write_bytes(bytes([index]))
            ab.base.write_json(directory / 'manifest.json', dict(commit=f'commit-{index}',
                source_worktree=dict(dirty=False), affinity_mode='qmp-vcpu', requested_node=0,
                assets=dict(la64=dict(kernel_sha256=dict(starryos=ab.base.sha256(kernel)),
                    image=str(image), image_sha256=ab.base.sha256(image), qemu=str(emulator),
                    qemu_sha256=ab.base.sha256(emulator), smp=12, memory='8G'))))

    def test_rejects_changed_inputs_before_starting_any_workload(self):
        (self.root / 'disk').write_bytes(b'changed disk')
        with patch.object(ab.profile, 'run') as run:
            with self.assertRaisesRegex(ValueError, 'image checksum mismatch'):
                ab.run_batch(self.root / 'result', *self.inputs, 'la64', 3)
            run.assert_not_called()
        self.assertFalse((self.root / 'result').exists())

    def fake_run(self, output, source, arch, mode, freq):
        self.assertEqual(mode, 'control')
        directory = output / f'{arch}-1'
        directory.mkdir(parents=True)
        ab.base.write_json(directory / 'affinity.json', dict(node=0, vcpu_cpus=[2, 4],
            emulator_cpus=[6], reserved_cpus=list(range(2, 8))))
        elapsed = next(self.times[source])
        return dict(ok=True, elapsed_s=elapsed)

    def test_completed_batch_uses_medians_and_records_all_successes(self):
        self.times = {self.inputs[0]: iter([100, 90, 110]), self.inputs[1]: iter([80, 120, 75])}
        output = self.root / 'result'
        with patch.object(ab.profile, 'run', side_effect=self.fake_run) as run:
            ab.run_batch(output, *self.inputs, 'la64', 3)
        self.assertEqual([call.args[1] for call in run.call_args_list],
                         [self.inputs[i] for i in (0, 1, 1, 0, 0, 1)])
        summary = json.loads((output / 'comparison.json').read_text())
        self.assertEqual(summary['variants']['control']['median_s'], 100)
        self.assertEqual(summary['variants']['candidate']['median_s'], 80)
        self.assertAlmostEqual(summary['candidate_change_percent'], -20)
        self.assertEqual(json.loads((output / 'status.json').read_text())['state'], 'complete')

    def test_failed_workload_stops_batch_without_comparison(self):
        output = self.root / 'result'
        with patch.object(ab.profile, 'run', side_effect=RuntimeError('workload failed')) as run:
            with self.assertRaisesRegex(RuntimeError, 'workload failed'):
                ab.run_batch(output, *self.inputs, 'la64', 3)
            self.assertEqual(run.call_count, 1)
        self.assertFalse((output / 'comparison.json').exists())
        self.assertEqual(json.loads((output / 'status.json').read_text())['state'], 'failed')

    def test_changed_placement_invalidates_the_batch(self):
        self.times = {self.inputs[0]: iter([100]), self.inputs[1]: iter([80])}
        output = self.root / 'result'

        def changed(output, source, *args):
            result = self.fake_run(output, source, *args)
            if source == self.inputs[1]:
                path = output / 'la64-1/affinity.json'
                actual = json.loads(path.read_text())
                actual['vcpu_cpus'] = [8, 10]
                ab.base.write_json(path, actual)
            return result

        with patch.object(ab.profile, 'run', side_effect=changed) as run:
            with self.assertRaisesRegex(RuntimeError, 'placement changed'):
                ab.run_batch(output, *self.inputs, 'la64', 3)
            self.assertEqual(run.call_count, 2)
        self.assertFalse((output / 'comparison.json').exists())


class FrozenLauncherTests(unittest.TestCase):
    def test_frozen_emulator_can_run_with_an_unavailable_host_default(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            assets = root / 'assets/rv64'
            assets.mkdir(parents=True)
            for name in ('starryos.bin', 'starryos.initramfs.cpio', 'disk.img'):
                (assets / name).touch()
            emulator = root / 'qemu-system-riscv64'
            emulator.write_text('#!/bin/sh\nprintf "# "\nread -r command\necho\necho BUILDSTORM_SCRIPT_EXIT=0\n')
            emulator.chmod(0o755)
            manifest = {
                'assets': {'rv64': {'qemu': str(emulator), 'image': str(assets / 'disk.img')}},
                'baseline_cpus': [min(os.sched_getaffinity(0))],
                'guest_command': 'true',
                'official_workload': False,
            }
            with (
                patch.dict(os.environ, QEMU_BIN_DIR=str(root / 'unavailable')),
                patch.object(ab.base, 'sample', side_effect=ProcessLookupError),
            ):
                result = ab.base.run_round(root, manifest, 'rv64', 1, timeout=5)
            self.assertTrue(result['ok'])


if __name__ == '__main__':
    unittest.main()
