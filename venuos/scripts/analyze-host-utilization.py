#!/usr/bin/env python3
"""Integrate saved process CPU traces without assigning guest compiler phases."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import shutil
import statistics


def analyze(run):
    result = json.loads((run/'result.json').read_text())
    assert result['ok']
    begin, end = (result['phases'][key] for key in ('compile_begin_s', 'compile_end_s'))
    rows = list(csv.DictReader((run/'host.tsv').open(), delimiter='\t'))
    bands = dict(below_200_percent_s=0., from_200_to_600_percent_s=0., at_least_600_percent_s=0.)
    cpu_s = 0.
    for previous, current in zip(rows, rows[1:]):
        low, high = max(begin, float(previous['elapsed_s'])), min(end, float(current['elapsed_s']))
        if high <= low:
            continue
        cpu = float(current['cpu_percent'])
        key = 'below_200_percent_s' if cpu < 200 else 'from_200_to_600_percent_s' if cpu < 600 else 'at_least_600_percent_s'
        bands[key] += high-low
        cpu_s += (high-low)*cpu/100
    sampled = sum(bands.values())
    assert 0 < sampled <= end-begin+1e-6
    return dict(source=str(run), elapsed_s=result['elapsed_s'], compile_envelope_s=end-begin,
        sampled_window_s=sampled, unobserved_window_s=max(0., end-begin-sampled),
        qemu_cpu_s_estimate=cpu_s, mean_busy_cores=cpu_s/sampled, **bands,
        host_sha256=hashlib.sha256((run/'host.tsv').read_bytes()).hexdigest(),
        result_sha256=hashlib.sha256((run/'result.json').read_bytes()).hexdigest())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--traps', type=Path, required=True)
    parser.add_argument('--prior', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    output = args.output.resolve()
    assert not (output/'host-utilization.json').exists()
    data = dict(diagnostic={arch: analyze(args.traps.resolve()/f'full-{arch}'/f'{arch}-1')
                           for arch in ('rv64', 'la64')}, prior_uninstrumented_rv12={})
    for system in ('linux', 'venuos'):
        rounds = []
        for number in (1, 2, 3):
            run = args.prior.resolve()/f'rv64-{system}-{number}/rv64-1'
            row = analyze(run)
            row['round'] = number
            rounds.append(row)
            target = output/'prior-rv12'/f'{system}-{number}'
            target.mkdir(parents=True, exist_ok=False)
            for name in ('result.json', 'host.tsv'):
                shutil.copy2(run/name, target/name)
        keys = ('elapsed_s', 'compile_envelope_s', 'qemu_cpu_s_estimate',
                'mean_busy_cores', 'below_200_percent_s',
                'from_200_to_600_percent_s', 'at_least_600_percent_s')
        data['prior_uninstrumented_rv12'][system] = dict(rounds=rounds,
            medians={key: statistics.median(row[key] for row in rounds) for key in keys})
    data['analyzer_sha256'] = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
    data['method'] = 'Weight each host.tsv CPU sample by its overlap with the serial-log compile envelope; CPU bands do not label guest phases.'
    data['limits'] = [
        'Process CPU includes TCG execution, helper, translation and emulator threads; it is not guest kernel CPU alone.',
        'Low process CPU utilization does not distinguish serial work, lock waits, I/O waits or host descheduling.',
        'A serial completion can arrive after the last CPU sample; uncovered envelope tails are reported, not extrapolated.',
        'Prior baseline is a separate uninstrumented cohort using the pre-Sstc Venuos kernel.',
        'Per-column medians can come from different rounds and must not be added as an exact elapsed-time decomposition.']
    (output/'host-utilization.json').write_text(json.dumps(data, indent=2)+'\n')
    print(json.dumps({key: value['medians'] for key, value in data['prior_uninstrumented_rv12'].items()}))


if __name__ == '__main__':
    main()
