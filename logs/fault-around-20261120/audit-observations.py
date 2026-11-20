#!/usr/bin/env python3
"""Audit saved reports against raw transport and compare hypothetical batch sizes."""
import hashlib
import importlib
import json
from pathlib import Path
import sys

ROOT = Path('/home/wzy/Venuos')
sys.path.insert(0, str(ROOT/'venuos/scripts'))
metrics = importlib.import_module('buildstorm-fault-metrics')
OUT = ROOT/'venuos/logs/fault-around-20261120'
reports = {}
placements = {}
for name, seconds, trigger in [('smoke', 12, None), ('la64-rdif-pcie-12s', 12, 'rdif-pcie')]:
    folder = OUT/name
    status = json.loads((folder/'status.json').read_text())
    if status['state'] != 'complete' or not status['result']['ok']:
        raise ValueError(f'{name}: incomplete workload')
    manifest = json.loads((folder/'manifest.json').read_text())
    console = folder/'la64-1/console.log'
    replay = metrics.recover(console.read_text(errors='replace'), 0, seconds, trigger_crate=trigger)
    metrics.resolve_image_paths(replay, manifest['assets']['la64']['image'])
    saved = json.loads((folder/'fault-metrics.json').read_text())
    if replay != saved:
        raise ValueError(f'{name}: saved report differs from raw replay')
    target = [row for row in saved['files_by_wait'] if (row['device'],row['inode']) == (64512,51658)]
    if len(target) != 1 or saved['fault_around']['dropped']:
        raise ValueError(f'{name}: target attribution or record loss')
    around = saved['fault_around']
    affinity = json.loads((folder/'la64-1/affinity.json').read_text())
    placements[name] = set(affinity['reserved_cpus'])
    rows = around['rows']
    per_shard = {}
    for row in rows:
        shard = str(row[1] % 32)
        per_shard[shard] = per_shard.get(shard, 0) + 1
    reports[name] = dict(commit=manifest['commit'], result=status['result'],
        console_sha256=hashlib.sha256(console.read_bytes()).hexdigest(),
        report_sha256=hashlib.sha256((folder/'fault-metrics.json').read_bytes()).hexdigest(),
        raw_replay_identical=True, target=target[0],
        observed_spaces=len({row[1] for row in rows}),
        observed_mappings=len({(row[1],row[2]) for row in rows}),
        maximum_shard_records=max(per_shard.values(), default=0),
        recorded=around['recorded'], dropped=around['dropped'],
        candidates=around['candidates'],
        fault_retries=saved['stages']['fault_retry']['count'],
        fault_failures=saved['stages']['fault_failed']['count'],
        vcpu_cpus=affinity['vcpu_cpus'], reserved_cpus=affinity['reserved_cpus'])
parallel = json.loads((OUT/'la64-rdif-pcie/la64-1/affinity.json').read_text())
if placements['smoke'] & set(parallel['reserved_cpus']):
    raise ValueError('overlapping physical core reservations')
(OUT/'analysis.json').write_text(json.dumps(dict(
    accepted_reports_complete=True, parallel_physical_cores_disjoint=True, reports=reports,
    rejected_round=dict(name='la64-rdif-pcie', source_records=75382, dropped=1682,
        whole_trace_accepted=False, complete_shard_subset_records=58998)),indent=2)+'\n')
for name, report in reports.items():
    print(name, report['recorded'], 'records,', report['dropped'], 'dropped')
    for candidate in report['candidates']:
        print(candidate)
