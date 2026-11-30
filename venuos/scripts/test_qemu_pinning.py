"""Whole-core leasing and thread-affinity behavior, without guest/kernel mocks."""

from contextlib import ExitStack
import importlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from qemu_pinning import Core, pin_threads, reserve_cores


class FrozenAssetsTest(unittest.TestCase):
    def test_symbol_archive_and_uefi_copy_match_current_maps(self):
        profiler = importlib.import_module('buildstorm-profile')
        baseline = importlib.import_module('buildstorm-baseline')
        if shutil.which('cpio') is None:
            self.skipTest('requires the host cpio tool')
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            frozen = output / 'assets/la64'
            boot = frozen / 'esp/EFI/BOOT'
            boot.mkdir(parents=True)
            expected = {'axbt': b'current backtrace map', 'axks': b'current symbols'}
            for extension, contents in expected.items():
                (frozen / f'starryos.{extension}').write_bytes(contents)
            archive = frozen / 'starryos.initramfs.cpio'
            archive.write_bytes(b'stale archive from a different ELF')
            manifest = {'assets': {'la64': {}}}
            profiler.prepare_symbols(output, 'la64', manifest)
            extracted = output / 'extracted'
            extracted.mkdir()
            with archive.open('rb') as source:
                subprocess.run(['cpio', '--extract', '--quiet', '--no-absolute-filenames'],
                               stdin=source, cwd=extracted, check=True)
            for extension, contents in expected.items():
                self.assertEqual((extracted / f'symbols/kernel.{extension}').read_bytes(), contents)
            self.assertEqual((boot / 'initramfs.cpio').read_bytes(), archive.read_bytes())
            baseline.verify_kernel_files(frozen, manifest['assets']['la64'])

    def test_verified_clone_is_independent_and_rejects_tampered_input(self):
        baseline = importlib.import_module('buildstorm-baseline')
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'source'
            kernel = source / 'assets/rv64/kernel'
            kernel.parent.mkdir(parents=True)
            kernel.write_bytes(b'kernel fixture')
            inputs = source / 'input'
            inputs.write_bytes(b'external input fixture')
            asset = {'kernel_sha256': {'kernel': baseline.sha256(kernel)},
                     'image': str(inputs), 'qemu': str(inputs),
                     'image_sha256': baseline.sha256(inputs), 'qemu_sha256': baseline.sha256(inputs)}
            (source / 'manifest.json').write_text(json.dumps({'commit': 'frozen-revision',
                                                           'assets': {'rv64': asset}}))
            output = Path(directory) / 'copy'
            output.mkdir()
            result = baseline.freeze(output, ['rv64'], True, 0, source)
            self.assertEqual(result['commit'], 'frozen-revision')
            self.assertEqual(baseline.sha256(output / 'assets/rv64/kernel'), asset['kernel_sha256']['kernel'])
            (output / 'assets/rv64/kernel').write_bytes(b'changed destination')
            self.assertEqual(baseline.sha256(kernel), asset['kernel_sha256']['kernel'])
            kernel.write_bytes(b'corrupt source')
            rejected = Path(directory) / 'rejected'
            rejected.mkdir()
            with self.assertRaisesRegex(ValueError, 'checksum mismatch'):
                baseline.freeze(rejected, ['rv64'], True, 0, source)
            self.assertFalse((rejected / 'manifest.json').exists())


class ProfileCompletionTest(unittest.TestCase):
    def test_official_success_requires_probe_completion_when_instrumented(self):
        baseline = importlib.import_module('buildstorm-baseline')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            guest = root / 'guest.py'
            guest.write_text('''import sys
print('# ', end='', flush=True)
sys.stdin.readline()
print('BUILDSTORM_TOOLCHAIN ok')
print('BUILDSTORM_MINIBUILD ok')
print('BUILDSTORM_BEGIN mode=multi')
print('BUILDSTORM_COMPILE mode=multi ok=true elapsed_s=1.23 cores=8 bytes=600000')
if sys.argv[1] == 'missed':
    print('No free KretprobeInstance available in pre_handler_kretprobe')
if sys.argv[1] != 'incomplete':
    print('VENUOS_PROFILE_PASS syscalls=1 lost=0 self_test_entries=0')
print('BUILDSTORM_SCRIPT_EXIT=0', flush=True)
sys.stdin.readline()
''')
            for mode in ('complete', 'incomplete', 'missed'):
                with self.subTest(mode=mode):
                    output = root / mode
                    output.mkdir()
                    manifest = {'assets': {'rv64': {'image': 'unused', 'qemu': sys.executable}},
                                'baseline_cpus': [max(os.sched_getaffinity(0))],
                                'measurement': 'count', 'require_probe': True,
                                'guest_command': '/venuos-profile -- /bin/sh /glibc/buildstorm_testcode.sh'}
                    command = shlex.join([sys.executable, '-u', str(guest), mode])
                    with patch.object(baseline.subprocess, 'check_output', return_value=command):
                        report = baseline.run_round(output, manifest, 'rv64', 1, 5)
                    self.assertEqual(report['ok'], mode == 'complete')
                    self.assertEqual(report['measurement'], 'count')
                    self.assertIn('compile_begin_s', report['phases'])


class CoreLeasingTest(unittest.TestCase):
    def test_competing_leases_reserve_siblings_and_release_as_a_unit(self):
        cores = [Core(0, index, 0, frozenset((2 * index, 2 * index + 1))) for index in range(6)]
        with tempfile.TemporaryDirectory() as directory, ExitStack() as first, ExitStack() as second:
            root = Path(directory)
            # Excluding either sibling makes that entire core unavailable.
            a = reserve_cores(cores, 2, 0, {1}, root, first)
            b = reserve_cores(cores, 2, 0, set(), root, second)
            self.assertTrue(all(not (left.siblings & right.siblings) for left in a for right in b))
            self.assertTrue(all(1 not in core.siblings for core in a))
            with ExitStack() as third:
                with self.assertRaises(RuntimeError):
                    reserve_cores(cores, 3, 0, set(), root, third)
            first.close()
            second.close()
            with ExitStack() as reused:
                self.assertEqual(len(reserve_cores(cores, len(cores), 0, set(), root, reused)), len(cores))

    def test_node_capacity_is_not_silently_satisfied_from_another_node(self):
        cores = [Core(0, 0, 0, frozenset((0, 1))), Core(1, 0, 1, frozenset((2, 3)))]
        with tempfile.TemporaryDirectory() as directory, ExitStack() as leases:
            with self.assertRaises(RuntimeError):
                reserve_cores(cores, 2, 0, set(), Path(directory), leases)
            self.assertEqual(reserve_cores(cores, 1, 1, {0}, Path(directory), leases)[0].node, 1)

    def test_thread_pinning_changes_real_scheduler_affinity_and_detects_missing_vcpu(self):
        cpus = sorted(os.sched_getaffinity(0))
        if len(cpus) < 2:
            self.skipTest('requires two allowed logical CPUs')
        child = subprocess.Popen(['sleep', '30'])
        try:
            pin_threads(child.pid, {child.pid: cpus[0]}, {cpus[1]})
            self.assertEqual(os.sched_getaffinity(child.pid), {cpus[0]})
            pin_threads(child.pid, {}, {cpus[1]})
            self.assertEqual(os.sched_getaffinity(child.pid), {cpus[1]})
            with self.assertRaises(RuntimeError):
                pin_threads(child.pid, {-1: cpus[0]}, {cpus[1]})
        finally:
            child.terminate()
            child.wait()


if __name__ == '__main__':
    unittest.main()
