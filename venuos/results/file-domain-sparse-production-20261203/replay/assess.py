from pathlib import Path
import json
p=Path(__file__).resolve().parent
load=lambda f:json.loads(f.read_text())
d=load(p/'disjoint/comparison.json');over=load(p/'overlap/comparison.json');c=load(p/'cargo-screen.json')
for table,overlap in [(d,False),(over,True)]:
 assert len(table)==12
 for row in table.values():
  for arm in ['control','candidate']:
   assert len(row[arm])==3
   for x in row[arm]:
    n=x['workers']; expected=n*sum(1+i%251 for i in range(4096//n)) if overlap else 509256
    assert x['pages']==4096 and x['cpu_samples']==n and x['checksum']==expected
primary=['one/8','open/8'];negative=['one/1','open/1','many/1','many/8']
control=negative+primary
g0=all(d[k]['median_ratio']<=.9 for k in primary) and all(d[k]['median_ratio']<=1.05 for k in negative)
g1=all(over[k]['median_ratio']<=1.05 for k in control)
m=load(p.parent/'inode-sparse/assessment.json');assert min(m['fraction_of_fixed64_extra_memory_removed'])>=.7
result=dict(disjoint={k:d[k]['median_ratio'] for k in control},overlap={k:over[k]['median_ratio'] for k in control},miniCargo=c,mini_wins=sum(x['cargo']<1 for x in c['pairs']),direct_disjoint_gate=g0,same_range_gate=g1,real_multicrate_exploratory_eligible=g0 and g1,scope='One small Cargo crate is not a multicrate BuildStorm scoring run. Native, memory, and Cargo gates are reported independently.')
(p/'assessment.json').write_text(json.dumps(result,indent=2)+'\n')
print(json.dumps(result))
