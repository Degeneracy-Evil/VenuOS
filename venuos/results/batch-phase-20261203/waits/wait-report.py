"""Compute CPU and lock-site denominators from a production-path diagnostic boot."""
import argparse,json
from pathlib import Path

def report(d):
    windows=json.loads((d/'result.json').read_text())
    index=-1
    for line in (d/'console.log').read_text(errors='replace').splitlines():
        if line.startswith('FAULT_PLAN n='):
            index+=1;windows[index]['attribution']={}
        elif line.startswith('hist attribution_') or line.startswith('hist sample_prep_domain_lookup ') or line.startswith('hist sample_prep_weak_identity '):
            _,name,total,maximum,*buckets=line.split();assert len(buckets)==32
            windows[index]['attribution'][name]={'count':sum(map(int,buckets)),'sum_ns':int(total),'max_ns':int(maximum)}
    assert index==len(windows)-1
    for w in windows:
        h=w['attribution']
        lookup=h['sample_prep_domain_lookup']['count']
        assert sum(h['attribution_domain_'+tag]['count'] for tag in ('ready','contended'))==lookup
        assert all(h['attribution_domain_'+tag]['count']==h['attribution_domain_'+tag+'_cpu']['count'] for tag in ('ready','contended'))
        weak=h['sample_prep_weak_identity']['count']
        assert all(h['attribution_weak_'+tag]['count']==weak for tag in ('capacity_wait','capacity_work','allocate','commit_wait','commit_work','dispose'))
        outer=w['stages']['batch_prepare']
        cpu=h['attribution_prepare_cpu'];assert outer['count']==cpu['count'] and cpu['sum_ns']>0
        w['prepare_wall_minus_oncpu_ns']=outer['total_ns']-cpu['sum_ns']
    return windows

if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('run',type=Path);a=p.parse_args()
    print(json.dumps(report(a.run),indent=2))
