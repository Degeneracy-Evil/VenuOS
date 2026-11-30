#!/usr/bin/env python3
"""Summarize all completed native BuildStorm pairs without dropping samples."""
import argparse
import json
from pathlib import Path
import statistics

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--output', required=True, type=Path)
args = parser.parse_args()
out = args.output.resolve()
read = lambda path: json.loads(path.read_text())
assert read(out/'status.json')['state']=='complete'
rows = read(out/'completed.json')
plan = read(out/'plan.json')['schedule']
assert len(rows)==len(plan)==18
groups = {}
for row, item in zip(rows, plan):
    assert row['passed'] and not row['preflight']
    assert all(row[k]==v for k,v in item.items())
    run = out/f"{row['arch']}-{row['variant']}-{row['system']}-{row['sample']}"
    events = read(run/'events.json')
    begin = [e['host_s'] for e in events if e['line']=='BUILDSTORM_BEGIN mode=multi']
    end = [e['host_s'] for e in events if e['line'].startswith('BUILDSTORM_COMPILE mode=multi ok=true ')]
    assert len(begin)==len(end)==1 and end[0]>begin[0]
    row['host_compile_span_s'] = end[0]-begin[0]
    key = row['arch']+'-'+row['variant']+'-'+row['system']
    groups.setdefault(key, []).append(row)
summary = {}
for key, samples in groups.items():
    assert [r['sample'] for r in samples]==[1,2,3]
    values = [r['elapsed_s'] for r in samples]
    assert len({r['bytes'] for r in samples})==1
    summary[key] = dict(samples_s=values, median_s=statistics.median(values),
                        range_s=[min(values),max(values)], artifact_bytes=samples[0]['bytes'],
                        host_compile_spans_s=[r['host_compile_span_s'] for r in samples])
ratios = {}
for arch,variant in [('la64','control'),('la64','fixed'),('rv64','fixed')]:
    venuos,linux = [summary[f'{arch}-{variant}-{s}']['median_s'] for s in ['venuos','linux']]
    pairs = [a/b for a,b in zip(summary[f'{arch}-{variant}-venuos']['samples_s'],
                               summary[f'{arch}-{variant}-linux']['samples_s'])]
    ratios[arch+'-'+variant] = dict(venuos_s=venuos, linux_s=linux,
                                   venuos_over_linux=venuos/linux,
                                   extra_s=venuos-linux, slower_percent=100*(venuos/linux-1),
                                   pair_ratios=pairs)
repair = {}
for system in ['venuos','linux']:
    before,after = [summary[f'la64-{v}-{system}']['median_s'] for v in ['control','fixed']]
    repair[system] = dict(before_s=before,after_s=after,saved_s=before-after,
                          reduction_percent=100*(1-after/before))
result = dict(groups=summary, comparisons=ratios, la64_repair=repair,
              relative_ratio_rv_over_la_fixed=ratios['rv64-fixed']['venuos_over_linux']/ratios['la64-fixed']['venuos_over_linux'],
              scope='All eighteen native runs. Ratios use medians; paired ratios also retained. '
                    'LA64 control is a matched local rebuild, not the installed official binary. '
                    'RV64 uses unchanged official QEMU. All use twelve vCPUs and 8 GiB.')
(out/'summary.json').write_text(json.dumps(result,indent=2)+'\n')
print(json.dumps(result,indent=2))
