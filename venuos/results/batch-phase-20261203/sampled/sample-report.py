"""Read exact sampled leaf denominators and per-site intervals without wall-time summation."""
import argparse, json, re, statistics
from pathlib import Path
STAGES={
 'prepare':['prep_leaf','prep_repin','prep_unpin','prep_domain_lookup','prep_file_reserve','prep_weak_identity','prep_deposit','prep_slot'],
 'owner':['owner_leaf','owner_precheck','owner_rmap','owner_file_finish','owner_map_insert','owner_drop']
}
def parse(d):
 result=json.loads((d/'result.json').read_text())
 index=-1
 for line in (d/'console.log').read_text(errors='replace').splitlines():
  if line.startswith('FAULT_PLAN n='):
   index+=1;result[index]['samples']={}
  elif line.startswith('hist sample_'):
   _,label,total,maximum,*buckets=line.split(); assert len(buckets)==32
   name=label.removeprefix('sample_');counts=sum(map(int,buckets));assert counts>0
   result[index]['samples'][name]={'count':counts,'total_ns':int(total),'max_ns':int(maximum),'mean_ns':int(total)/counts}
 assert index==len(result)-1
 for r in result:
  s=r['samples'];assert set(s)==set(sum(STAGES.values(),[]))
  for group,names in STAGES.items():
   ref=s[names[0]]
   matched=all(s[label]['count']==ref['count'] for label in names)
   r.setdefault('scope',{})[group]={'denominator':ref['count'],'matched':matched,'same_count_raw_shares':{k:s[k]['total_ns']/ref['total_ns'] if s[k]['count']==ref['count'] else None for k in names[1:]}}
 return result
if __name__=='__main__':
 p=argparse.ArgumentParser(description=__doc__);p.add_argument('run',type=Path);a=p.parse_args();print(json.dumps(parse(a.run),indent=2))
