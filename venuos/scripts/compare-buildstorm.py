#!/usr/bin/env python3
"""Apply a predeclared single-run timing screen to the concurrent experiment."""

import argparse
import json
from pathlib import Path


def compare(directory):
    plan = json.loads((directory / 'experiment.json').read_text())
    source = Path(plan['source'])
    reference = json.loads((source / 'summary.json').read_text())
    original_inputs = json.loads((source / 'manifest.json').read_text())
    limit = plan['screen_absolute_change_percent']
    rows = {}
    for arch, job in plan['jobs'].items():
        run = Path(job['directory'])
        state = json.loads((run / 'status.json').read_text())
        if state['state'] == 'failed':
            raise RuntimeError(f'{arch} failed, so the timing screen cannot pass')
        if state['state'] != 'complete':
            raise RuntimeError(f'{arch} has not completed')
        measured_inputs = json.loads((run / 'manifest.json').read_text())
        for key in ('kernel_sha256', 'qemu_sha256', 'image_sha256', 'smp', 'memory'):
            if measured_inputs['assets'][arch][key] != original_inputs['assets'][arch][key]:
                raise RuntimeError(f'{arch}: compared inputs differ: {key}')
        measurements = json.loads((run / 'rounds.json').read_text())
        if len(measurements) != 1 or not measurements[0]['ok']:
            raise RuntimeError(f'{arch}: require exactly one successful concurrent round')
        current = measurements[0]['elapsed_s']
        median = reference[arch]['median_s']
        delta = 100 * (current / median - 1)
        rounds = [item['elapsed_s'] for item in reference[arch]['rounds']]
        rows[arch] = {'serial_median_s': median, 'serial_min_s': min(rounds),
                      'serial_max_s': max(rounds), 'concurrent_s': current,
                      'change_percent': delta, 'within_screen': abs(delta) <= limit}
    result = {'screen_absolute_change_percent': limit, 'architectures': rows,
              'parallel_allowed_for_development': all(row['within_screen'] for row in rows.values()),
              'scope': 'combined pinning/NUMA/concurrency screen; one sample does not prove equivalence'}
    (directory / 'comparison.json').write_text(json.dumps(result, indent=2) + '\n')
    lines = ['arch\tserial_median_s\tconcurrent_s\tchange_percent\twithin_screen']
    lines.extend(f'{arch}\t{row["serial_median_s"]}\t{row["concurrent_s"]}\t{row["change_percent"]:.4f}\t{row["within_screen"]}'
                 for arch, row in rows.items())
    (directory / 'comparison.tsv').write_text('\n'.join(lines) + '\n')
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    args = parser.parse_args()
    print(json.dumps(compare(args.directory.resolve()), indent=2))
