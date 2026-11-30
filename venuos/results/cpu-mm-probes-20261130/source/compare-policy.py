#!/usr/bin/env python3
"""Compare the RV64 THP control without treating it as a second ISA matrix."""
import argparse
import json
from pathlib import Path
import statistics

parser=argparse.ArgumentParser(description=__doc__)
parser.add_argument('--output',type=Path,required=True)
args=parser.parse_args();out=args.output.resolve()
read=lambda p:json.loads(p.read_text())
plan=read(out/'nohuge-rv64.json');assert plan['state']=='complete' and len(plan['completed'])==6
base=read(out/'summary-default.json');cases=[r['case'] for r in base['rows']];data={}
for name in plan['completed']:
 r=read(Path(name)/'results.json');assert r['passed'] and r['arch']=='rv64' and r['policy']=='nohuge' and r['scale']==4
 assert [x['case'] for x in r['rows']]==cases
 for row in r['rows']:data.setdefault((r['system'],row['case']),[]).append(row)
rows=[]
for old in base['rows']:
 case=old['case'];new={}
 for system in ['venuos','linux']:
  samples=sorted(data[system,case],key=lambda x:x['sample']);assert len(samples)==3
  previous=old['architectures']['rv64']['systems'][system]['samples']
  for i,row in enumerate(samples):
   assert (row['operations'],row['bytes'])==(previous[i]['operations'],previous[i]['bytes'])
   if case not in ('getpid','protect_remote_2m'):assert row['check']==previous[i]['check']
  new[system]=dict(samples=samples,median_ms=statistics.median(x['ns']/1e6 for x in samples),range_ms=[min(x['ns']/1e6 for x in samples),max(x['ns']/1e6 for x in samples)])
 rows.append(dict(case=case,default=old['architectures']['rv64'],nohuge=new,nohuge_venuos_over_linux=new['venuos']['median_ms']/new['linux']['median_ms']))
prepared=read(out/'prepared.json');linux_config=Path(prepared['inputs']['rv64']['linux']['directory'])/'assets/rv64/linux.config';config=linux_config.read_text();assert '# CONFIG_TRANSPARENT_HUGEPAGE is not set' in config
result=dict(rows=rows,linux_config_thp_compiled=False,scope='Six interleaved RV64 runs of the exact same static probe and frozen kernels. PR_SET_THP_DISABLE before new mappings. Linux RV64 already has CONFIG_TRANSPARENT_HUGEPAGE unset, so a Linux timing change cannot be assigned solely to THP page-size changes; control flow, allocation/layout and QEMU translation effects remain possible.')
(out/'policy-summary.json').write_text(json.dumps(result,indent=2)+'\n')
for row in rows:
 if row['case'] in ('integer','pi','warm_read_dense','warm_memcpy','chase_32m','anon_cycle','protect_resident_2m','fork_cow','file_private_cycle'):
  d=row['default'];n=row['nohuge'];print(row['case'],'default',*(round(d['systems'][s]['median_total_ms'],3) for s in ['venuos','linux']),'nohuge',*(round(n[s]['median_ms'],3) for s in ['venuos','linux']),'ratio',round(row['nohuge_venuos_over_linux'],3))
