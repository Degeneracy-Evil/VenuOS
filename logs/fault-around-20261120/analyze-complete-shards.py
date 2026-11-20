#!/usr/bin/env python3
"""Analyze only unsaturated shards, preserving the rejection of the whole 30 s trace."""
from collections import Counter
import importlib
import json
from pathlib import Path
import re
import sys

ROOT=Path('/home/wzy/Venuos')
sys.path.insert(0,str(ROOT/'venuos/scripts'))
metrics=importlib.import_module('buildstorm-fault-metrics')
from fault_around import analyze
folder=ROOT/'venuos/logs/fault-around-20261120/la64-rdif-pcie'
console=(folder/'la64-1/console.log').read_text(errors='replace')
block=re.search(r'(?ms)^VENUOS_FAULT_REPORT_BEGIN\n(.*?)^VENUOS_FAULT_REPORT_END$',console).group(1)
rows=[list(map(int,line.split()[1:])) for line in block.splitlines() if line.startswith('around ')]
metadata=next(list(map(int,line.split()[1:])) for line in block.splitlines() if line.startswith('around_meta '))
width,capacity,stored,dropped=metadata
if len(rows)!=stored or not dropped or capacity%32:
    raise ValueError('unexpected incomplete-trace metadata')
counts=Counter(row[1]%32 for row in rows)
quota=capacity//32
if any(count>quota for count in counts.values()):
    raise ValueError('shard exceeded its declared quota')
excluded=sorted(shard for shard,count in counts.items() if count==quota)
complete=[row for row in rows if row[1]%32 not in excluded]
# Format 9 adds only the around section. The remaining histogram wire rows
# retain format 8 and are passed unchanged to its existing strict decoder.
core='\n'.join(line for line in block.splitlines() if not line.startswith(('around ','around_meta ')))+'\n'
core=core.replace('window 9 ','window 8 ',1)
core_console=console.replace(block,core,1)
summary=metrics.recover(core_console,0,30,trigger_crate='rdif-pcie')
manifest=json.loads((folder/'manifest.json').read_text())
metrics.resolve_image_paths(summary,manifest['assets']['la64']['image'])
partial=analyze(complete,[width,capacity,len(complete),0],summary['begin_ns'],summary['end_ns'])
partial.pop('rows')
report=dict(producer_format=9,scope='Only shards below capacity over the entire 30 s window',
    whole_trace_accepted=False, source_records=stored, source_dropped=dropped,
    shard_quota=quota, shard_counts=dict(counts),excluded_full_shards=excluded,
    excluded_recorded_rows=stored-len(complete), complete_scope_records=len(complete),
    complete_scope_dropped=0, complete_scope_spaces=len({r[1] for r in complete}),
    candidates=partial['candidates'],core_histograms=summary,
    caveat='Excludes saturated shards and their address spaces. Selection can bias candidate rates. '
    'Only the subset is complete. A separate shorter whole-window run is required.')
(folder/'partial-analysis.json').write_text(json.dumps(report,indent=2)+'\n')
print({k:v for k,v in report.items() if k not in ('core_histograms','shard_counts')})
