from pathlib import Path
import csv,json,statistics
HERE=Path(__file__).resolve().parent;ROOT=Path('/home/wzy/Venuos')
read=lambda p:json.loads(p.read_text())
assert read(HERE/'pipeline-state.json')['state']=='complete'
rows=read(HERE/'timing/completed.json');assert len(rows)==6 and all(r['result']['ok'] for r in rows)
samples={k:[r['result']['elapsed_s'] for r in rows if r['variant']==k] for k in ['control','candidate']}
medians={k:statistics.median(v) for k,v in samples.items()};ranges={k:dict(min=min(v),max=max(v),range=max(v)-min(v)) for k,v in samples.items()}
pairs=[]
for n in range(1,4):
 t={r['variant']:r['result']['elapsed_s'] for r in rows if r['round']==n};pairs.append(dict(round=n,**t,saved_s=t['control']-t['candidate']))
def host_cpu(row):
 start=row['result']['phases']['compile_begin_s'];end=row['result']['phases']['compile_end_s']
 with (Path(row['directory'])/'rv64-1/host.tsv').open() as stream:samples=list(csv.DictReader(stream,delimiter='\t'))
 total=0.0;previous=None
 for sample in samples:
  t=float(sample['elapsed_s'])
  if previous is not None:total+=max(0,min(t,end)-max(previous,start))*float(sample['cpu_percent'])/100
  previous=t
 return dict(variant=row['variant'],round=row['round'],cpu_s=total,observed_host_window_s=end-start,mean_cores=total/(end-start))
def instructions(data):
 result={};kinds=data['instruction_kinds']
 for p,priv in enumerate(['user','supervisor','reserved','machine']):
  result[priv]={kind:sum(c['instructions_by_priv'][p][i] for c in data['cpus']) for i,kind in enumerate(kinds) if kind!='unused'}
 return result
current=read(HERE/'counts/counts.json');old=read(ROOT/'venuos/results/sfence-residual-20261129/profiles/venuos/counts.json')
assert current['started'] and current['stopped'];new_i=instructions(current);old_i=instructions(old)
sfence=lambda data:sum(row['sfence_all']+row['sfence_page'] for row in data.values())
syscalls=lambda data:{str(n):sum(row['count'] for c in data['cpus'] for row in c['syscalls'] if row['nr']==n) for n in [220,435,221,226,222,215]}
result=dict(samples_s=samples,medians_s=medians,ranges_s=ranges,paired=pairs,saved_s=medians['control']-medians['candidate'],time_reduction_percent=100*(1-medians['candidate']/medians['control']),count_comparison=dict(control_prior=old_i,candidate=new_i,control_prior_sfence=sfence(old_i),candidate_sfence=sfence(new_i),sfence_reduction=sfence(old_i)-sfence(new_i),sfence_reduction_percent=100*(1-sfence(new_i)/sfence(old_i)),syscalls_prior=syscalls(old),syscalls_candidate=syscalls(current),clone_parent_return_matching_complete=read(HERE/'counts/summary.json')['clone_return_matching_complete']),linux_references=dict(current_prior_one_sample_s=560.22,historical_three_sample_median_s=567.32,scope='Independent previous official-QEMU RV12 runs; not contemporaneous Linux pairs.'),validation=read(HERE/'pipeline-state.json')['rows'],scope='Official unchanged QEMU, Svvptc on, diagnostic RV12/8GiB, three interleaved pairs. Only candidate enables fork-defer-flush. No probes in native timing.')
host_rows=[host_cpu(r) for r in rows];result['median_paired_saved_s']=statistics.median(p['saved_s'] for p in pairs);result['host_cpu_proxy']=dict(rows=host_rows,medians_cpu_s={v:statistics.median(r['cpu_s'] for r in host_rows if r['variant']==v) for v in ['control','candidate']},scope='One-second QEMU process CPU interval integration over host compile-output boundaries. Not guest or kernel CPU time; boundary error about one sample interval.')
(HERE/'analysis.json').write_text(json.dumps(result,indent=2)+'\n');print(json.dumps(result,indent=2))
