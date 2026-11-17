#!/usr/bin/env python3
"""Validate a finished profiling series and report observer cost and syscall rows."""

import argparse
import json
from pathlib import Path
import re


def read(path):
    return json.loads(path.read_text())


def inputs(directory, arch):
    manifest = read(directory / 'manifest.json')
    asset = manifest['assets'][arch]
    affinity = read(directory / f'{arch}-1/affinity.json')
    return {**{key: asset[key] for key in
               ('kernel_sha256', 'image_sha256', 'qemu_sha256', 'smp', 'memory')},
            **{key: affinity[key] for key in ('node', 'vcpu_cpus', 'emulator_cpus')}}


def summarize(directory):
    plan = read(directory / 'experiment.json')
    limit = plan['bpf_overhead_screen_percent']
    report = {'overhead_screen_percent': limit, 'architectures': {},
              'scope': 'single-run development screen; negative changes may be measurement noise; '
                       'qperf uses another QEMU and is excluded from timing comparisons'}
    lines = ['arch\tmode\telapsed_s\tcontrol_s\tchange_percent\twithin_screen']
    for arch in plan['architectures']:
        results = {}
        for mode in plan['modes']:
            run = directory / mode / arch
            if read(run / 'status.json')['state'] != 'complete':
                raise RuntimeError(f'{mode}/{arch} has not completed successfully')
            result = read(run / 'result.json')
            if not result['ok'] or result['elapsed_s'] <= 0:
                raise RuntimeError(f'{mode}/{arch} has no valid official workload result')
            results[mode] = result
        reference = inputs(directory / 'control' / arch, arch)
        control = results['control']['elapsed_s']
        rows = {}
        for mode in ('count', 'latency'):
            run = directory / mode / arch
            if inputs(run, arch) != reference:
                raise RuntimeError(f'{mode}/{arch}: timing inputs or actual CPU placement differ')
            console = (run / f'{arch}-1/console.log').read_text(errors='replace')
            if not re.search(r'(?m)^VENUOS_PROFILE_PASS [^\r\n]*\blost=0(?:\s|$)', console):
                raise RuntimeError(f'{mode}/{arch}: probe completion/loss check failed')
            data = re.search(r'(?m)^syscall\tentries\tsampled_completions\ttotal_ns\tmax_ns\r?\n'
                             r'((?:\d+\t\d+\t\d+\t\d+\t\d+\r?\n)+)', console)
            if data is None:
                raise RuntimeError(f'{mode}/{arch}: syscall table is missing')
            syscalls = [tuple(map(int, row.split())) for row in data[1].splitlines()]
            if any(completions > entries for _, entries, completions, _, _ in syscalls):
                raise RuntimeError(f'{mode}/{arch}: completions exceed entries')
            table = ['syscall\tentries\tsampled_completions\ttotal_ns\tmax_ns\tsampled_mean_ns']
            table.extend('\t'.join(map(str, row)) + '\t' +
                         (f'{row[3] / row[2]:.2f}' if row[2] else '')
                         for row in sorted(syscalls, key=lambda row: row[1], reverse=True))
            (run / 'syscalls.tsv').write_text('\n'.join(table) + '\n')
            elapsed = results[mode]['elapsed_s']
            delta = 100 * (elapsed / control - 1)
            rows[mode] = {'elapsed_s': elapsed, 'change_percent': delta,
                          'within_screen': delta <= limit,
                          'total_entries': sum(row[1] for row in syscalls),
                          'sampled_completions': sum(row[2] for row in syscalls)}
            lines.append(f'{arch}\t{mode}\t{elapsed}\t{control}\t{delta:.4f}\t{delta <= limit}')
        report['architectures'][arch] = {'control_s': control, 'observers': rows,
                                        'qperf': results['qperf']['qperf']}
    (directory / 'observer-cost.tsv').write_text('\n'.join(lines) + '\n')
    (directory / 'analysis.json').write_text(json.dumps(report, indent=2) + '\n')
    return report


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    args = parser.parse_args()
    print(json.dumps(summarize(args.directory.resolve()), indent=2))
