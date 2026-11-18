"""Recompute the final LA observer-cost comparison from frozen evidence."""
import csv
import hashlib
import json
from pathlib import Path
import re

batch = Path(__file__).resolve().parents[1]
output = Path(__file__).resolve().parent
prepared = json.loads((batch / 'prepared/manifest.json').read_text())
reports, sources, assets, placements = {}, {}, [], []


def digest(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


for mode in ('control', 'latency'):
    run = batch / mode
    directory = run / 'la64-1'
    manifest = json.loads((run / 'manifest.json').read_text())
    asset = manifest['assets']['la64']
    assets.append(asset)
    assert asset == prepared['assets']['la64']
    assert not manifest.get('qemu_extra_args')
    for name, expected in asset['kernel_sha256'].items():
        assert digest(run / 'assets/la64' / name) == expected, name
    result = json.loads((directory / 'result.json').read_text())
    assert result['ok'] and result['script_exit'] == 0 and not result['timeout']
    assert json.loads((run / 'status.json').read_text())['state'] == 'complete'
    affinity = json.loads((directory / 'affinity.json').read_text())
    assert affinity['state'] == 'exited'
    placements.append({key: affinity[key] for key in ('node', 'vcpu_cpus', 'emulator_cpus')})
    console = (directory / 'console.log').read_text(errors='replace')
    assert 'No free KretprobeInstance' not in console
    assert 'panicked at' not in console and 'MemoryAccessAddressError' not in console
    assert 'scripted total = 180.0 / 180.0' in (directory / 'judge.txt').read_text()
    begin, end = (result['phases'][key] for key in ('compile_begin_s', 'compile_end_s'))
    with (directory / 'host.tsv').open() as source:
        rows = [{key: float(value) for key, value in row.items()}
                for row in csv.DictReader(source, delimiter='\t')]
    duration = cpu_seconds = read_bytes = write_bytes = 0.0
    for a, b in zip(rows, rows[1:]):
        overlap = min(end, b['elapsed_s']) - max(begin, a['elapsed_s'])
        if overlap <= 0:
            continue
        fraction = overlap / (b['elapsed_s'] - a['elapsed_s'])
        duration += overlap
        cpu_seconds += b['cpu_percent'] * overlap / 100
        read_bytes += (b['read_bytes'] - a['read_bytes']) * fraction
        write_bytes += (b['write_bytes'] - a['write_bytes']) * fraction
    assert duration > 0 and min(read_bytes, write_bytes) >= 0
    reports[mode] = {'result': result, 'placement': placements[-1], 'resources': {
        'sampled_wall_s': duration, 'host_cpu_s': cpu_seconds,
        'mean_host_cpu_cores': cpu_seconds / duration,
        'host_read_mib': read_bytes / 2**20, 'host_write_mib': write_bytes / 2**20}}
    if mode == 'latency':
        marker = re.search(r'(?m)^VENUOS_PROFILE_PASS syscalls=(\d+) lost=(\d+) terminated_samples=(\d+)', console)
        assert marker and int(marker[2]) == 0
        counters = [tuple(map(int, match)) for match in re.findall(
            r'(?m)^(\d+)\t(\d+)\t(\d+)\t(\d+)\t(\d+)\r?$', console)]
        assert len(counters) == int(marker[1])
        total_ns = sum(row[3] for row in counters)
        reports[mode]['probe'] = {
            'syscalls': len(counters), 'entries': sum(row[1] for row in counters),
            'sampled_completions': sum(row[2] for row in counters),
            'lost': int(marker[2]), 'terminated_samples': int(marker[3]),
            'pending_empty': True, 'total_sampled_ns': total_ns,
            'futex_98_sampled_ns': next(row[3] for row in counters if row[0] == 98),
            'scope': 'all wrapped script, including untimed preparation; per-CPU/per-syscall 1/1024 sampling'}
        (output / 'latency-syscalls.tsv').write_text(
            'syscall\tentries\tsampled_completions\ttotal_ns\tmax_ns\n'
            + ''.join('\t'.join(map(str, row)) + '\n' for row in counters))
    for path in [run / 'manifest.json', run / 'status.json'] + [
            directory / name for name in ('result.json', 'console.log', 'host.tsv', 'judge.txt', 'affinity.json')]:
        sources[str(path.relative_to(batch))] = digest(path)

assert assets[0] == assets[1] and placements[0] == placements[1]
for path_key, hash_key in [('qemu', 'qemu_sha256'), ('image', 'image_sha256')]:
    assert digest(Path(assets[0][path_key])) == assets[0][hash_key]
comparison = {
    'compile_delta_s': reports['latency']['result']['elapsed_s'] - reports['control']['result']['elapsed_s'],
    'compile_overhead_percent': (reports['latency']['result']['elapsed_s'] / reports['control']['result']['elapsed_s'] - 1) * 100,
    'wall_overhead_percent': (reports['latency']['result']['wall_s'] / reports['control']['result']['wall_s'] - 1) * 100}
report = {'state': 'complete', 'arch': 'la64', 'input_hashes_and_placement_match': True,
          'probe_sha256': prepared['probe_sha256'], 'runs': reports, 'comparison': comparison,
          'limits': ['One sequential control/latency pair; not a three-round median or a stable 5% budget guarantee.',
                     'Latency includes blocking; aggregate nanoseconds do not identify CPU hotspots.',
                     'Background backup uses a different CPU, but memory and storage remain shared.',
                     'No final full-workload RV rerun in this batch.']}
(output / 'comparison.json').write_text(json.dumps(report, indent=2) + '\n')
(output / 'sources.sha256.json').write_text(json.dumps(sources, indent=2) + '\n')
print(json.dumps(report, indent=2))
