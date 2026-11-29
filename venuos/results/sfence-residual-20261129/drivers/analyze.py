from pathlib import Path
from collections import Counter
import csv,hashlib,json
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
read=lambda p:json.loads(p.read_text())
sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
assert read(HERE/'post-native-state.json')['state']=='complete'
rows=read(HERE/'timing/completed.json');assert len(rows)==4 and all(r['result']['ok'] for r in rows)
times={system:{mode:next(r['result']['elapsed_s'] for r in rows if r['system']==system and r['mode']==mode) for mode in ('off','on')} for system in ('venuos','linux')}
gaps={mode:dict(extra_s=times['venuos'][mode]-times['linux'][mode],extra_percent=100*(times['venuos'][mode]/times['linux'][mode]-1)) for mode in ('off','on')}
def host_cpu(row):
 result=row['result'];start=result['phases']['compile_begin_s'];end=result['phases']['compile_end_s']
 with (Path(row['directory'])/'rv64-1/host.tsv').open() as stream:samples=list(csv.DictReader(stream,delimiter='\t'))
 cpu=0.0;previous=None
 for sample in samples:
  t=float(sample['elapsed_s'])
  if previous is not None:
   overlap=max(0,min(t,end)-max(previous,start));cpu+=overlap*float(sample['cpu_percent'])/100
  previous=t
 return dict(system=row['system'],mode=row['mode'],cpu_s=cpu,observed_host_window_s=end-start,mean_cores=cpu/(end-start),scope='QEMU host CPU interval integration; one-second samples, host output boundaries; not guest-process CPU time.')
profiles={}
for system in ('venuos','linux'):
 source=HERE/('count-'+system);data=read(source/'counts.json');summary=read(source/'summary.json');assert summary['result']['ok']
 syscalls=Counter();ecalls=[0]*4;instructions=[[0]*len(data['instruction_kinds']) for _ in range(4)];mmap=Counter()
 for cpu in data['cpus']:
  for r in cpu['syscalls']:syscalls[r['nr']]+=r['count']
  for p in range(4):
   ecalls[p]+=cpu['ecall_by_priv'][p]
   for k,count in enumerate(cpu['instructions_by_priv'][p]):instructions[p][k]+=count
  for r in cpu['mmap_prot_flags']:mmap[int(r['key'],0)]+=r['count']
 outcomes=data['clone_outcomes'];categories=Counter()
 for r in outcomes:
  flags=int(r['flags'],0)
  name='threads' if flags&0x10000 else ('shared_mm_processes' if flags&0x100 else 'private_mm_processes')
  categories[name]+=r['successes']
  if flags&0x4000:categories['vfork_successes']+=r['successes']
 by_priv={label:{kind:instructions[p][k] for k,kind in enumerate(data['instruction_kinds']) if kind!='unused'} for p,label in ((0,'user'),(1,'supervisor'),(2,'reserved'),(3,'machine'))}
 profiles[system]=dict(syscalls=[dict(nr=nr,count=count) for nr,count in syscalls.most_common()],ecall_by_priv=ecalls,instructions_by_priv=by_priv,sfence_total=sum(v['sfence_all']+v['sfence_page'] for v in by_priv.values()),sfence_sinval_total=sum(v['sfence_all']+v['sfence_page']+v['sinval_all']+v['sinval_page'] for v in by_priv.values()),clone_outcomes=outcomes,clone_success_categories=dict(categories),category_counts_known_flags_only=True,parent_return_matching_complete=summary['clone_return_matching_complete'],unknown_clone3_flags=summary['clone3_unknown_flags'],pending=data['pending'],collisions=data['collisions'],mmap_prot_flags=[dict(prot=key>>32,flags=hex(key&0xffffffff),count=count) for key,count in mmap.most_common()],counts_sha256=sha(source/'counts.json'))
output=dict(source_head='52007b7',kernel_source_commit='14181b70ae3b5fadde77f3879b9fd81fff9045ea',native_times_s=times,native_gaps=gaps,gap_change_s=gaps['off']['extra_s']-gaps['on']['extra_s'],diagnostic_only=True,native_comparison=read(HERE/'timing/comparison.json'),host_cpu=[host_cpu(r) for r in rows],profiles=profiles,limits=['One native sample per system/model; screening only.','Diagnostic emulator precision is not a Venuos production optimization or an official competition result.','The model affects all address-directed SFENCE instructions; it does not assign causal seconds to a single kernel function.','Profiles use the official QEMU binary and a separate marker image; elapsed times excluded from native timing.','Clone outcomes require complete machine-context return matching; entry arguments are not a kernel PID lifecycle identity.'])
(HERE/'analysis.json').write_text(json.dumps(output,indent=2)+'\n')
print(json.dumps(dict(native_times_s=times,gaps=gaps,gap_change_s=output['gap_change_s'],profiles={k:dict(sfence_total=v['sfence_total'],clone_success_categories=v['clone_success_categories'],parent_return_matching_complete=v['parent_return_matching_complete'],top_syscalls=v['syscalls'][:12]) for k,v in profiles.items()}),indent=2))
