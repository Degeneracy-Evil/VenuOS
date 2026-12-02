from pathlib import Path
import importlib.util,json,statistics
s=Path(__file__).resolve().parent
d=s.parent
sp=importlib.util.spec_from_file_location('domain_memory_compare',d/'inode-memory/compare.py')
compare=importlib.util.module_from_spec(sp);sp.loader.exec_module(compare)
observed={arm:compare.data(arm) for arm in ['high16','high64','sparse64']}
def diff(arm,field):
 x=observed[arm];return [a[field]-b[field] for a,b in zip(x['many'],x['one'])]
field='resident_minus_warm_heap_bytes'; h16,h64,lazy=[diff(a,field) for a in observed]
saving=[(b-c)/(b-a) for a,b,c in zip(h16,h64,lazy)]
times=json.loads((s/'primary/comparison.json').read_text())
key=['one/1','open/1','many/1','one/8','open/8','many/8']
for v in times.values():
 for arm in ['control','candidate']:
  assert all(r['pages']==4096 and r['cpu_samples']==r['workers'] and r['checksum']==509256 for r in v[arm])
score={k:times[k]['median_ratio'] for k in key}
summary=dict(readings=observed,resident_many_minus_one={a:diff(a,field) for a in observed},unmapped_many_minus_one={a:diff(a,'residual_unmapped_minus_warm_heap_bytes') for a in observed},fraction_of_fixed64_extra_memory_removed=saving,native_medians=score,sparse_memory_native_gate=min(saving)>=.7 and max(score.values())<=1.05,eligibility='Requires separate deterministic publication/OOM and full RV kernel regressions. A single official pair is exploratory.')
(s/'assessment.json').write_text(json.dumps(summary,indent=2)+'\n')
print(score,saving,summary['sparse_memory_native_gate'])
