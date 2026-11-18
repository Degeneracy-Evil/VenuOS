#!/usr/bin/env python3
"""Screen qperf callback cost with identical QEMU and a fixed syscall workload."""

import argparse
import importlib
import json
from pathlib import Path
import subprocess

profile = importlib.import_module('buildstorm-profile')
base = profile.base


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--prepared', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--arch', choices=base.TARGETS, required=True)
    parser.add_argument('--timeout', type=int, default=300)
    parser.add_argument('--callback-stride', type=int)
    args = parser.parse_args()
    if args.timeout <= 0:
        parser.error('timeout must be positive')
    if args.callback_stride is not None and not 1 <= args.callback_stride <= 1048576:
        parser.error('callback stride must be in 1..=1048576')
    source = args.prepared.resolve()
    output = args.output.resolve()
    output.mkdir(parents=True)
    original = json.loads((source / 'manifest.json').read_text())
    qemu = Path.home() / 'opt/qemu-11.1.1/bin' / f'qemu-system-{base.TARGETS[args.arch][2]}'
    qemu_hash = base.sha256(qemu)
    qemu_version = subprocess.check_output([str(qemu), '--version'], text=True).splitlines()[0]
    reports = []
    # Bookend controls expose drift; these short runs include boot, not compile.
    for name, callchain, frequency in [('control-before', None, None),
                                        ('fp-19', 'fp', 19), ('fp-1', 'fp', 1),
                                        ('leaf-19', 'leaf', 19), ('control-after', None, None)]:
        base.write_json(output / 'status.json', {'state': 'running', 'mode': name})
        run = output / name
        run.mkdir()
        manifest = base.freeze(run, [args.arch], True, original['requested_node'], source)
        manifest['assets'][args.arch].update(qemu=str(qemu), qemu_sha256=qemu_hash,
                                            qemu_version=qemu_version)
        manifest.update(measurement='qperf-observer-cost-screen', official_workload=False,
                        require_probe=True, guest_command='/venuos-profile --latency --sample-every 1')
        if callchain:
            manifest['qemu_extra_args'] = profile.qperf_arguments(
                run / 'assets' / args.arch / 'starryos', run / f'{args.arch}-1/qperf.bin', frequency)
            manifest['qemu_extra_args'][1] = manifest['qemu_extra_args'][1].replace(
                'callchain=fp', f'callchain={callchain}')
            if args.callback_stride is not None:
                manifest['qemu_extra_args'][1] += f',callback_stride={args.callback_stride}'
            manifest['qperf_plugin_sha256'] = base.sha256(base.ROOT / 'tools/qperf/target/release/libqperf.so')
        base.write_json(run / 'manifest.json', manifest)
        result = base.run_round(run, manifest, args.arch, 1, args.timeout)
        result['mode'] = name
        summary = run / f'{args.arch}-1/qperf.summary.txt'
        if callchain and summary.exists():
            result['qperf'] = dict(line.split(' = ', 1) for line in summary.read_text().splitlines())
            result['ok'] = result['ok'] and all(
                int(result['qperf'].get(key, -1)) == 0 for key in ('dropped_samples', 'sample_failures'))
            result['ok'] = result['ok'] and int(result['qperf'].get('samples', 0)) > 0
        elif callchain:
            result['ok'] = False
        reports.append(result)
        base.write_json(output / 'results.json', reports)
        if not result['ok']:
            base.write_json(output / 'status.json', {'state': 'failed', 'result': result})
            return 1
    controls = [report['wall_s'] for report in reports if report['mode'].startswith('control-')]
    for report in reports:
        report['wall_ratio_range'] = [report['wall_s'] / max(controls), report['wall_s'] / min(controls)]
    base.write_json(output / 'results.json', reports)
    base.write_json(output / 'status.json', {'state': 'complete', 'scope':
        'boot plus 32-thread/32000-syscall self-test; includes BPF in all modes; not BuildStorm overhead'})
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
