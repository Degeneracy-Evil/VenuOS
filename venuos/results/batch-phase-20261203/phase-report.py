"""Reproduce file fault phase counts and CPU-time attribution from the serial device."""
import importlib.util, json, re, sys
from pathlib import Path
STAGES=('batch_plan_wait','batch_plan_work','batch_plan_lookup','batch_plan_clock','batch_prepare',
        'batch_validate','batch_validate_lookup','batch_validate_clock','batch_pte','batch_cached_pte','batch_owner','batch_receipt')

def report(directory, profile, node):
    lines=(directory/'console.log').read_text(errors='replace').splitlines()
    assert profile and lines.count('FAULT_PLAN_PASS')==lines.count('FAULT_PLAN_EXIT=0')==1
    windows=[]
    for s in lines:
        if m:=re.fullmatch(r'FAULT_PLAN n=([18]) round=(\d+) ns=(\d+) pgfault=(\d+) sum=(\d+)',s):
            n,r,t,p,checksum=map(int,m.groups()); assert p>=128 and checksum==509256
            windows.append({'workers':n,'round':r,'wall_ns':t,'faults':p,'stages':{}})
        elif m:=re.fullmatch(r'BATCH_PHASE_CPU workers=(\d+) round=(\d+) cpu_ns=(\d+)',s):
            n,r,t=map(int,m.groups());w=windows[-1];assert (n,r)==(w['workers'],w['round']) and t>0
            w['sum_worker_oncpu_ns']=t
        elif s.startswith('hist '):
            _,stage,total,maximum,*buckets=s.split()
            if stage in STAGES:
                assert len(buckets)==32 and stage not in windows[-1]['stages']
                windows[-1]['stages'][stage]={'count':sum(map(int,buckets)),'total_ns':int(total),'max_ns':int(maximum)}
    assert [(w['workers'],w['round']) for w in windows]==[(1,0),(8,0),(8,1),(1,1)]
    for w in windows:
        t=w['stages'];assert 'sum_worker_oncpu_ns' in w and set(t)==set(STAGES)
        assert all(v['count']>0 for v in t.values())
        # Child intervals can include our time spent recording a stage in the parent.
        assert t['batch_pte']['total_ns']<=t['batch_cached_pte']['total_ns']
        assert t['batch_plan_lookup']['total_ns']<=t['batch_plan_work']['total_ns']
        assert t['batch_validate_lookup']['total_ns']<=t['batch_validate']['total_ns']
    place=json.loads((directory/'placement.json').read_text());assert place['node']==node and len(set(place['vcpu_cpus']))==12
    (directory/'result.json').write_text(json.dumps(windows,indent=2)+'\n')
    return [(w['workers'],w['sum_worker_oncpu_ns']) for w in windows]

if __name__=='__main__':
    root=Path(sys.argv.pop(1)).resolve()
    if sys.argv[1]=='--offline':
        print(report(Path(sys.argv[2]),True,int(sys.argv[3])))
    else:
        imp=importlib.util.spec_from_file_location('plan',root/'venuos/experiments/fault-plan/run.py')
        plan=importlib.util.module_from_spec(imp);imp.loader.exec_module(plan)
        plan.check=report
        plan.main()
