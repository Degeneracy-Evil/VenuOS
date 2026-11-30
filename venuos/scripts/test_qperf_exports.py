"""CLI integration: preserve samples across phases and reject damaged recordings."""

import importlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
ANALYZER = Path(os.environ.get('QPERF_ANALYZER', ROOT / 'tools/qperf/target/release/qperf-analyzer'))


def unsigned(value):
    # bincode standard unsigned varints; only a fixture encoder, no reader copy.
    if value < 251:
        return bytes([value])
    width, tag = next((width, tag) for width, tag in ((2, 251), (4, 252), (8, 253))
                      if value < 1 << (8 * width))
    return bytes([tag]) + value.to_bytes(width, 'little')


class QperfExports(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        source = self.root / 'work.c'
        source.write_text('__attribute__((always_inline)) inline int inline_step(int v) {\n'
            'volatile int x = v + 1; return x;\n}\n'
            '__attribute__((noinline)) int __someboot_main(void) { return inline_step(1); }\n'
            'int main(void) { return __someboot_main(); }\n')
        self.elf = self.root / 'work'
        subprocess.run(['cc', '-O1', '-g', '-no-pie', str(source), '-o', str(self.elf)], check=True)
        symbols = subprocess.check_output(['nm', '-P', str(self.elf)], text=True)
        self.pc = int(next(row.split()[2] for row in symbols.splitlines()
                           if row.startswith('__someboot_main ')), 16)
        self.caller = int(next(row.split()[2] for row in symbols.splitlines()
                               if row.startswith('main ')), 16)
        self.raw = self.root / 'qperf.bin'
        self.write_recording(self.pc)

    def write_recording(self, pc):
        # Return PCs are resolved at ip-1. Keep distinct lookup addresses so a
        # one-entry cache must evict, rather than hitting the same PC twice.
        self.raw.write_bytes(b''.join(unsigned(t * 10**9) + unsigned(pc)
            + unsigned(0x8000) + unsigned(0x8010) + unsigned(0) + b'\x01'
            + unsigned(2) + unsigned(pc) + unsigned(self.caller + 1)
            for t in range(5) for _ in range(50)))

    def resolve(self, *options):
        return subprocess.run([str(ANALYZER), 'resolve', '-e', str(self.elf),
            str(self.raw), str(self.root / 'out.folded'), *options], capture_output=True, text=True)

    def test_damaged_recording_is_rejected_after_valid_samples(self):
        with self.raw.open('ab') as stream:
            stream.write(b'\xfd\x01')
        result = self.resolve('--strict-v3')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('record', result.stderr)

    def test_inline_detail_can_be_omitted_without_removing_physical_callers(self):
        # Select an instruction inside the inline body, beyond the prologue.
        symbols = subprocess.check_output(['nm', '-S', '-P', str(self.elf)], text=True)
        size = int(next(row.split()[3] for row in symbols.splitlines()
                        if row.startswith('__someboot_main ')), 16)
        pc = next(self.pc + offset for offset in range(size) if 'inline_step' in
            subprocess.check_output(['addr2line', '-f', '-i', '-e', str(self.elf),
                                     hex(self.pc + offset)], text=True))
        self.write_recording(pc)
        result = self.resolve('--strict-v3')
        self.assertEqual(result.returncode, 0, result.stderr)
        expanded = (self.root / 'out.folded').read_text()
        self.assertIn('inline_step', expanded)
        result = self.resolve('--strict-v3', '--no-inline')
        self.assertEqual(result.returncode, 0, result.stderr)
        collapsed = (self.root / 'out.folded').read_text()
        self.assertNotIn('inline_step', collapsed)
        self.assertIn('__someboot_main', collapsed)
        self.assertEqual(len(expanded.splitlines()), len(collapsed.splitlines()))

    def test_streaming_phase_exports_preserve_every_sample_with_tiny_cache(self):
        stats = self.root / 'stats.json'
        for outside, expected in ((False, 100), (True, 150)):
            result = self.resolve('--strict-v3', '--start-sec', '1', '--stop-sec', '3',
                '--symbol-cache-size', '1', '--no-inline', '--stats', str(stats),
                *(['--outside-window'] if outside else []))
            self.assertEqual(result.returncode, 0, result.stderr)
            report = json.loads(stats.read_text())
            self.assertEqual(report['selected_records'], expected)
            self.assertEqual(report['selected_frames'], 2 * expected)
            self.assertEqual(report['raw_records'], expected + sum(report[key] for key in (
                'samples_excluded_inside', 'samples_excluded_before', 'samples_excluded_after')))
            self.assertEqual(sum(int(line.rsplit(' ', 1)[1]) for line in
                (self.root / 'out.folded').read_text().splitlines()), expected)
            evicted = (self.root / 'out.folded').read_bytes()
            result = self.resolve('--strict-v3', '--start-sec', '1', '--stop-sec', '3',
                '--no-inline', *(['--outside-window'] if outside else []))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((self.root / 'out.folded').read_bytes(), evicted)

    def test_buildstorm_export_covers_full_timed_and_non_timed_intervals(self):
        profile = importlib.import_module('buildstorm-profile')
        run = self.root / 'rv64-1'
        run.mkdir()
        frozen = self.root / 'assets/rv64'
        frozen.mkdir(parents=True)
        shutil.copy2(self.elf, frozen / 'starryos')
        shutil.copy2(self.raw, run / 'qperf.bin')
        (run / 'console.log').write_text(f'Jumping to main entry point at 0x{self.pc:x}\n')
        (run / 'qperf.summary.txt').write_text('samples = 250\ndropped_samples = 0\n'
            'sample_failures = 0\nmax_stack_depth = 256\n')
        workload = {'ok': True, 'phases': {
            'plugin_install_s': 0, 'compile_begin_s': 1, 'compile_end_s': 3}}
        result = profile.analyze_qperf(self.root, 'rv64', workload)
        self.assertEqual(result['intervals']['full']['selected_records'], 250)
        self.assertEqual(result['intervals']['timed']['selected_records'], 100)
        self.assertEqual(result['intervals']['non-timed']['selected_records'], 150)
        for name in ('full', 'timed', 'non-timed'):
            self.assertGreater((run / name / 'flamegraph.svg').stat().st_size, 0)
        (self.root / 'manifest.json').write_text(json.dumps({'assets': {'rv64': {
            'kernel_sha256': {'starryos': profile.base.sha256(frozen / 'starryos')}}}}))
        (run / 'result.json').write_text(json.dumps(workload))
        (self.root / 'status.json').write_text('{"state":"complete"}\n')
        cli = ['python3', str(ROOT / 'venuos/scripts/buildstorm-profile.py'), 'analyze',
               '--arch', 'rv64', '--output', str(self.root)]
        offline = subprocess.run(cli, capture_output=True, text=True)
        self.assertEqual(offline.returncode, 0, offline.stderr)
        self.assertEqual(json.loads((self.root / 'analysis-status.json').read_text())['state'], 'complete')
        # A plausible-looking SVG must not certify an incomplete/corrupt run.
        for saved, summary in ((dict(workload, ok=False), 'samples = 250\ndropped_samples = 0'),
                (workload, 'samples = 251\ndropped_samples = 0'),
                (workload, 'samples = 250\ndropped_samples = 1')):
            (run / 'qperf.summary.txt').write_text(summary + '\nsample_failures = 0\nmax_stack_depth = 256\n')
            with self.assertRaises(RuntimeError):
                profile.analyze_qperf(self.root, 'rv64', saved)
            self.assertFalse((run / 'coverage.json').exists())
        offline = subprocess.run(cli, capture_output=True, text=True)
        self.assertNotEqual(offline.returncode, 0)
        self.assertEqual(json.loads((self.root / 'analysis-status.json').read_text())['state'], 'failed')
        self.assertEqual(json.loads((self.root / 'status.json').read_text())['state'], 'complete')


if __name__ == '__main__':
    unittest.main()
