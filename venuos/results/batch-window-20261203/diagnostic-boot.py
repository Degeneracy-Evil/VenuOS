"""Replay the existing fault-plan boot using the read-window histograms."""
import importlib.util
import json
import re
import sys
from pathlib import Path

STAGES=('batch_lease_alone','batch_lease_overlap','batch_install_alone','batch_install_overlap','batch_lease_fallback')

def check(directory, profile, node):
    assert profile
    lines=(directory/'console.log').read_text(errors='replace').splitlines()
    assert lines.count('FAULT_PLAN_PASS')==lines.count('FAULT_PLAN_EXIT=0')==1
    windows=[]
    for line in lines:
        if m:=re.fullmatch(r'BATCH_SOURCES distinct_files=(\d+) workers=(\d+)',line):
            windows.append({'files':int(m[1]),'workers':int(m[2]),'stages':{}})
        elif m:=re.fullmatch(r'FAULT_PLAN n=(\d+) round=(\d+) ns=(\d+) pgfault=(\d+) sum=(\d+)',line):
            w=windows[-1]
            assert int(m[1])==w['workers'] and int(m[5])==509256 and int(m[4])>=128
            assert 'checksum' not in w
            w['checksum']=int(m[5])
        elif line.startswith('hist '):
            _,stage,total,maximum,*buckets=line.split()
            if stage in STAGES:
                assert len(buckets)==32
                assert stage not in windows[-1]['stages']
                windows[-1]['stages'][stage]={'count':sum(map(int,buckets)),'total_ns':int(total),'max_ns':int(maximum)}
    assert [(w['workers'],w['files']) for w in windows]==[(1,1),(8,1),(8,8),(1,1)]
    for w in windows:
        assert w['checksum']==509256 and w['stages'].keys()==set(STAGES)
        s=w['stages']
        admitted=sum(s[k]['count'] for k in STAGES[:2])
        attempts=admitted+s['batch_lease_fallback']['count']
        assert admitted>0 and admitted<=attempts and sum(s[k]['count'] for k in STAGES[2:4])<=admitted
        w['admitted']=admitted;w['attempts']=attempts
    p=json.loads((directory/'placement.json').read_text())
    assert p['node']==node and len(set(p['vcpu_cpus']))==12 and len(p['emulator_cpus'])==1
    (directory/'diagnostic.json').write_text(json.dumps(windows,indent=2)+'\n')
    return windows

if __name__=='__main__':
    root=Path(sys.argv.pop(1)).resolve()
    spec=importlib.util.spec_from_file_location('fault_plan',root/'venuos/experiments/fault-plan/run.py')
    plan=importlib.util.module_from_spec(spec)
    spec.loader.exec_module(plan)
    if sys.argv[1]=='--offline':print(check(Path(sys.argv[2]),True,int(sys.argv[3])))
    else:
        plan.check=check
        plan.main()
