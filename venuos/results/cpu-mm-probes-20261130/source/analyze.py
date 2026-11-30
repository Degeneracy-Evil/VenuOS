#!/usr/bin/env python3
"""Compare matched workloads and expose each sample and host clock check."""
import argparse
import json
from pathlib import Path
import statistics

parser=argparse.ArgumentParser(description=__doc__)
parser.add_argument('--output',type=Path,required=True)
parser.add_argument('--policy',choices=['default','nohuge'],default='default')
args=parser.parse_args();out=args.output.resolve()
read=lambda p:json.loads(p.read_text())
plan=read(out/('matrix-'+args.policy+'.json'));assert plan['state']=='complete'
runs=[(Path(p),read(Path(p)/'results.json')) for p in plan['completed']]
assert len(runs)==12 and all(r['passed'] for _,r in runs)
cases=list(runs[0][1]['rows'][i]['case'] for i in range(len(runs[0][1]['rows'])))
checks={};data={};metadata={};clock_checks=[];thread_spans=[]
for path,run in runs:
 assert [r['case'] for r in run['rows']]==cases
 key=(run['arch'],run['system'])
 events=read(path/'events.json');begins={};ends={}
 metadata[str(path.name)]=next(json.loads(e['line'].split(' ',1)[1]) for e in events if e['line'].startswith('MICRO_META '))
 for e in events:
  if e['line'].startswith('MICRO_BEGIN '):begins[e['line'].split(' ',1)[1]]=e['host_s']
  elif e['line'].startswith('MICRO_RESULT '):ends[json.loads(e['line'].split(' ',1)[1])['case']]=e['host_s']
 threads=next(json.loads(e['line'].split(' ',1)[1])['ns'] for e in events if e['line'].startswith('MICRO_CPU_THREADS '))
 assert len(threads)==12 and all(v>0 for v in threads)
 recorded=next(r for r in run['rows'] if r['case']=='integer_12_max_work')
 assert max(threads)==recorded['ns']
 thread_spans.append(dict(run=path.name,ns=threads,maximum_ns=max(threads),minimum_ns=min(threads)))
 for row in run['rows']:
  data.setdefault((*key,row['case']),[]).append(dict(row))
  ckey=(run['arch'],run['sample'],row['case'])
  if row['case'] not in ('getpid','protect_remote_2m'):
   assert checks.setdefault(ckey,row['check'])==row['check'],('checksum mismatch',ckey)
  if row['case'] in ('integer','pi','integer_12_total'):
   host=ends[row['case']]-begins[row['case']]
   clock_checks.append(dict(run=path.name,case=row['case'],guest_s=row['ns']/1e9,host_s=host,difference_s=host-row['ns']/1e9))
rows=[]
for case in cases:
 item=dict(case=case,architectures={})
 for arch in ['rv64','la64']:
  systems={}
  for system in ['venuos','linux']:
   samples=sorted(data[arch,system,case],key=lambda r:r['sample']);assert len(samples)==3
   assert len({(r['operations'],r['bytes']) for r in samples})==1
   values=[r['ns']/r['operations'] for r in samples]
   systems[system]=dict(samples=samples,median_ns_per_operation=statistics.median(values),min_ns_per_operation=min(values),max_ns_per_operation=max(values),median_total_ms=statistics.median(r['ns']/1e6 for r in samples))
  assert systems['venuos']['samples'][0]['operations']==systems['linux']['samples'][0]['operations']
  ratio=systems['venuos']['median_ns_per_operation']/systems['linux']['median_ns_per_operation']
  item['architectures'][arch]=dict(systems=systems,venuos_over_linux=ratio)
 item['relative_ratio_rv_over_la']=item['architectures']['rv64']['venuos_over_linux']/item['architectures']['la64']['venuos_over_linux']
 rows.append(item)
result=dict(policy=args.policy,scale=plan['scale'],rows=rows,metadata=metadata,cpu_host_clock_checks=clock_checks,worker_wall_spans=thread_spans,scope='Three interleaved serial pairs per ISA; identical static executable per ISA and unchanged frozen kernels. Per-operation units differ across cases; consult probe definitions. Ratios locate an operation, not its contribution to BuildStorm. Base page sizes and default population policies may differ.')
(out/('summary-'+args.policy+'.json')).write_text(json.dumps(result,indent=2)+'\n')
text=['| 操作 | RV64 Venuos / ms | RV64 Linux / ms | RV 比值 | LA64 Venuos / ms | LA64 Linux / ms | LA 比值 | 比值之比 |','| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |']
def display_ratio(value):return f'{value:.3g}' if value<0.01 else f'{value:.2f}'
for r in rows:
 rv=r['architectures']['rv64'];la=r['architectures']['la64'];value=lambda a,s:a['systems'][s]['median_total_ms']
 text.append(f"| `{r['case']}` | {value(rv,'venuos'):.3f} | {value(rv,'linux'):.3f} | {display_ratio(rv['venuos_over_linux'])} | {value(la,'venuos'):.3f} | {value(la,'linux'):.3f} | {display_ratio(la['venuos_over_linux'])} | {display_ratio(r['relative_ratio_rv_over_la'])} |")
(out/('table-'+args.policy+'.md')).write_text('\n'.join(text)+'\n')
print('\n'.join(text))
