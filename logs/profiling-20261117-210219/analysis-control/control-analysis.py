"""Reproduce host-resource comparisons from finished BuildStorm control rounds."""
import csv
import hashlib
import json
import math
from pathlib import Path
import re
import sys

batch = Path(sys.argv[1]).resolve()
output = batch / 'analysis-control'
output.mkdir(exist_ok=True)
reports = {}
series = {}
checks = {}

def aggregate(intervals, begin, end):
    duration = cpu = read = write = 0.0
    peak = 0
    distribution = [0.0] * 4
    for a, b in intervals:
        overlap = min(end, b['elapsed_s']) - max(begin, a['elapsed_s'])
        if overlap <= 0:
            continue
        fraction = overlap / (b['elapsed_s'] - a['elapsed_s'])
        duration += overlap
        cpu += b['cpu_percent'] * overlap / 100
        peak = max(peak, b['rss_bytes'])
        read += (b['read_bytes'] - a['read_bytes']) * fraction
        write += (b['write_bytes'] - a['write_bytes']) * fraction
        cores = b['cpu_percent'] / 100
        distribution[0 if cores < 2 else 1 if cores < 4 else 2 if cores < 6 else 3] += overlap
    if duration <= 0 or min(read, write) < 0:
        raise ValueError('missing samples or non-monotonic I/O counters')
    return {'sampled_wall_s': duration, 'host_cpu_s': cpu, 'mean_host_cpu_cores': cpu / duration,
            'rss_peak_gib': peak / 2**30, 'host_read_mib': read / 2**20,
            'host_write_mib': write / 2**20,
            'cpu_wall_distribution_percent': {key: value / duration * 100 for key, value in zip(
                ['below_2', '2_to_4', '4_to_6', '6_or_more'], distribution)}}

for arch in ('rv64', 'la64'):
    run = batch / 'control' / arch
    directory = run / f'{arch}-1'
    result = json.loads((run / 'result.json').read_text())
    manifest = json.loads((run / 'manifest.json').read_text())
    prepared = json.loads((batch / 'prepared' / arch / 'manifest.json').read_text())
    affinity = json.loads((directory / 'affinity.json').read_text())
    assert result['ok'] and result['script_exit'] == 0 and not result['timeout']
    assert json.loads((run / 'status.json').read_text())['state'] == 'complete'
    assert manifest['assets'][arch] == prepared['assets'][arch]
    assert affinity['state'] == 'exited'
    for name, expected in manifest['assets'][arch]['kernel_sha256'].items():
        with (run / 'assets' / arch / name).open('rb') as source:
            assert hashlib.file_digest(source, 'sha256').hexdigest() == expected
    begin = result['phases']['compile_begin_s']
    end = result['phases']['compile_end_s']
    with (directory / 'host.tsv').open() as source:
        rows = [{k: float(v) for k, v in row.items()} for row in csv.DictReader(source, delimiter='\t')]
    intervals = list(zip(rows, rows[1:]))
    report = {'official_elapsed_s': result['elapsed_s'], 'wall_s': result['wall_s'],
              'window_begin_s': begin, 'window_end_s': end,
              'resources': aggregate(intervals, begin, end),
              'placement': {key: affinity[key] for key in ('node', 'vcpu_cpus', 'emulator_cpus')}}
    text = (directory / 'console.log').read_text(errors='replace')
    after_begin = text.split('BUILDSTORM_BEGIN mode=multi', 1)[1]
    report['compile_packages'] = sorted(set(re.findall(r'(?m)^\s*Compiling (\S+) v', after_begin)))
    bins = []
    for index in range(10):
        start = begin + (end - begin) * index / 10
        stop = begin + (end - begin) * (index + 1) / 10
        bins.append({'progress_start_percent': index * 10, 'progress_end_percent': (index + 1) * 10,
                     **aggregate(intervals, start, stop)})
    report['normalized_deciles'] = bins
    reports[arch] = report
    series[arch] = [entry['mean_host_cpu_cores'] for entry in bins]
    for path in [directory / name for name in ('result.json', 'host.tsv', 'console.log', 'judge.txt', 'affinity.json')] + [run / 'manifest.json']:
        with path.open('rb') as source:
            checks[str(path.relative_to(batch))] = hashlib.file_digest(source, 'sha256').hexdigest()

x, y = series['rv64'], series['la64']
xm, ym = sum(x) / len(x), sum(y) / len(y)
correlation = sum((a-xm)*(b-ym) for a,b in zip(x,y)) / math.sqrt(sum((a-xm)**2 for a in x)*sum((b-ym)**2 for b in y))
a, b = (set(reports[arch]['compile_packages']) for arch in ('rv64','la64'))
comparison = {'la_time_reduction_percent': (1-reports['la64']['official_elapsed_s']/reports['rv64']['official_elapsed_s'])*100,
              'rv_to_la_elapsed_ratio': reports['rv64']['official_elapsed_s']/reports['la64']['official_elapsed_s'],
              'cpu_decile_pearson_r': correlation,
              'common_compile_packages': len(a & b), 'union_compile_packages': len(a | b),
              'rv_only_compile_packages': sorted(a-b), 'la_only_compile_packages': sorted(b-a)}
report = {'architectures': reports, 'comparison': comparison,
          'limits': ['CPU is host QEMU process usage, including helper threads; not guest useful CPU time.',
                     'Deciles align relative elapsed time, not identical Cargo tasks; correlation is descriptive, not statistical equivalence.',
                     'Physical I/O accounting excludes host page-cache hits and is not guest I/O volume.',
                     'One run per architecture, with different SMP counts and instruction emulation; no kernel-hotspot equivalence claim.',
                     'Both controls have completed; BPF and qperf workload data are still pending.']}
(output / 'comparison.json').write_text(json.dumps(report, indent=2) + '\n')
(output / 'sources.sha256.json').write_text(json.dumps(checks, indent=2) + '\n')
with (output / 'cpu-deciles.tsv').open('w') as destination:
    destination.write('progress_start_percent\tprogress_end_percent\trv_host_cpu_cores\tla_host_cpu_cores\n')
    for i, (rv, la) in enumerate(zip(x,y)):
        destination.write(f'{i*10}\t{(i+1)*10}\t{rv:.5f}\t{la:.5f}\n')
print(json.dumps({'comparison':comparison,'architectures':{k:{'elapsed_s':v['official_elapsed_s'],'resources':v['resources']} for k,v in reports.items()}}, indent=2))
print((output / 'cpu-deciles.tsv').read_text())
