#!/usr/bin/env python3
"""Exercise observation transport rejection and scheduler time attribution."""
import base64
import csv
from collections import Counter
import gzip
import importlib.util
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).with_name('analyze-observations.py')
spec = importlib.util.spec_from_file_location('observations', SCRIPT)
observations = importlib.util.module_from_spec(spec)
spec.loader.exec_module(observations)


def event(kind, timestamp, subject, values=(), stack=(), identity=1 << 32):
    return (kind, timestamp, identity, subject, *values, *([0] * (8 - len(values))),
            *stack, *([0] * (8 - len(stack))))


def fixture(events=None):
    if events is None:
        events = [event(5, 20, 101, (1, 2, 99)), event(2, 30, 0, (101, 1, 0)),
              event(2, 70, 101, (0, 3, 0)), event(3, 100, 101, (1, 0)),
              event(2, 120, 0, (101, 1, 0)), event(2, 150, 101, (0, 4, 0)),
              event(4, 130, 101, (0, 1, 1, 1), (0x1000,)),
              event(1, 140, 101, (98, 35, (1 << 64) - 11, 0x8000, 128), (0x1100,)),
              event(4, 130, 999, (1, 1, 1, 1), (0x2000,)), event(3, 250, 101)]
    meta = dict(format=1, phase='compile', begin_ns=10, end_ns=200,
                events=len(events), lost=0, deferred_dropped_delta=0,
                kinds={str(k):v for k,v in Counter(e[0] for e in events).items()})
    text = 'VENUOS_OBSERVATION_META ' + json.dumps(meta) + '\n'
    for kind, data in [('EVENTS', b''.join(struct.pack('<20Q', *e) for e in reversed(events))),
                       ('MAPPINGS', b'[]')]:
        packed = gzip.compress(data)
        text += (f'VENUOS_ARTIFACT_BEGIN kind={kind} bytes={len(packed)} encoding=base64-gzip\n'
                 'VENUOS_ARTIFACT_DATA ' + base64.b64encode(packed).decode() + '\n'
                 f'VENUOS_ARTIFACT_END kind={kind}\n')
    return text + 'VENUOS_OBSERVATION_PASS\nVENUOS_PROFILE_PASS syscalls=1 lost=0\n'


class Observations(unittest.TestCase):
    def test_public_analysis_attributes_only_complete_scoped_intervals(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            console = root / 'console.log'
            console.write_text(fixture())
            output = root / 'analysis'
            subprocess.run(['python3', str(SCRIPT), str(console), '--output', str(output)],
                           check=True, capture_output=True, text=True)
            report = json.loads((output / 'report.json').read_text())
            self.assertEqual(report['threads']['101']['observed_on_cpu_ns'], 70)
            self.assertEqual(report['threads']['101']['blocked_to_wake_ns'], 30)
            self.assertEqual(report['threads']['101']['runnable_to_run_ns'], 20)
            self.assertEqual(report['scheduler_unknown_transitions'], {})
            self.assertEqual(report['cpu_samples'], 1)
            self.assertEqual(report['events_outside_window'], 1)
            self.assertEqual(report['scheduler_cpu_events_outside_tree'], 1)
            self.assertIn('\t128\tprivate\t-11\t1\t35\t35\t',
                          (output / 'futex-objects.tsv').read_text())

    def test_delayed_window_keeps_preexisting_process_identity(self):
        events = [event(5, 20, 101, (1, 2, 99)),
                  event(3, 110, 101),
                  event(2, 120, 0, (101, 1, 0)),
                  event(4, 130, 101, (0, 1, 1, 1), (0x1000,)),
                  event(2, 180, 101, (0, 4, 0))]
        text = fixture(events).replace('"format": 1', '"format": 2').replace('"begin_ns": 10', '"begin_ns": 100')
        meta, raw, _, _ = observations.read_run(text, 0)
        report, _, _, _ = observations.analyze(meta, raw)
        self.assertEqual(report['cpu_samples'], 1)
        self.assertEqual(report['threads']['101']['observed_on_cpu_ns'], 60)
        self.assertEqual(report['lifecycle_context_events'], 1)
        self.assertEqual(report['window_boundary_counts'], {'wake_without_pre_window_block': 1})
        self.assertEqual(report['scheduler_unknown_transitions'], {})

    def test_reused_pid_does_not_merge_distinct_futex_objects(self):
        _, events, _, _ = observations.read_run(fixture(), 0)
        events = [event(5, 20, 101, (99, 1, 201)) if row[0] == 5 else
                  event(1, 140, 101, (98, 35, 0, 0x8000, 128), (0x1100,)) if row[0] == 1 else row
                  for row in events]
        events += [event(5, 160, 202, (99, 1, 201)),
                   event(1, 170, 202, (98, 5, 0, 0x8000, 128), (0x1100,))]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            console = root / 'console.log'; console.write_text(fixture(events))
            output = root / 'analysis'
            subprocess.run(['python3', str(SCRIPT), str(console), '--output', str(output)],
                           check=True, capture_output=True, text=True)
            with (output / 'futex-objects.tsv').open() as stream:
                rows = list(csv.DictReader(stream, delimiter='\t'))
            self.assertEqual(len(rows), 2)
            self.assertEqual({row['samples'] for row in rows}, {'1'})
            self.assertEqual(len({row['process_epoch'] for row in rows}), 2)

    def test_transport_rejects_loss_corruption_and_later_run_completion(self):
        valid = fixture()
        observations.read_run(valid, 0)
        for invalid in [valid.replace('"lost": 0', '"lost": 1'),
                        valid.replace('"deferred_dropped_delta": 0', '"deferred_dropped_delta": 1'),
                        valid.replace('VENUOS_ARTIFACT_DATA ', 'VENUOS_ARTIFACT_DATA !', 1),
                        valid.replace('VENUOS_PROFILE_PASS syscalls=1 lost=0\n',
                                      'Error: pending entries\nVENUOS_PROFILE_BEGIN\nVENUOS_PROFILE_PASS lost=0\n')]:
            with self.subTest(invalid=invalid[:100]), self.assertRaises(ValueError):
                observations.read_run(invalid, 0)


if __name__ == '__main__':
    unittest.main()
