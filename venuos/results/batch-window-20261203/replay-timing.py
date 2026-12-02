"""Run the frozen three-pair timing campaign and re-parse its raw serial output."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys

def digest(p):
    with p.open('rb') as f:
        return hashlib.file_digest(f,'sha256').hexdigest()

def report(d):
    all_rows={}; common=None
    for arm,index in ORDER:
        cell=d/f'{arm}-{index}'
        data=json.loads((cell/'result.json').read_text())
        placement=json.loads((cell/'placement.json').read_text())
        lines=(cell/'console.log').read_text(errors='replace').splitlines()
        assert lines.count('MM_PROBE_PASS')==lines.count('MM_PROBE_EXIT=0')==1
        assert digest(cell/'console.log')==data['console_sha256']
        rows=[]
        for line in lines:
            if line.startswith('MM_RESULT '):
                kv=dict(w.split('=') for w in line.split()[1:])
                rows.append({k:(v if k=='mode' else int(v)) for k,v in kv.items()})
        assert data['rows']==rows and len(rows)==8
        assert {(r['mode'],r['workers']) for r in rows}=={(m,n) for m in ('thread','process') for n in (1,2,4,8)}
        assert all(r['round']==index and r['checksum']==509256 and r['pages']==4096 and r['ns']>=r['active_ns']>0 for r in rows)
        inputs=data['inputs'];assert placement['node']==inputs['node']
        shared=[inputs[k] for k in ('initrd','disk','probe','qemu','vcpus','cpu','memory','node','cpus')]+[placement['vcpu_cpus'],placement['emulator_cpus']]
        assert common in (None,shared)
        common=shared
        for r in rows:all_rows[arm,index,r['mode'],r['workers']]=r
    profiles={}
    for m in ('thread','process'):
        for n in (1,2,4,8):
            base,patch=[[all_rows[a,i,m,n]['ns'] for i in (1,2,3)] for a in ('control','candidate')]
            ratios=[t/c for t,c in zip(patch,base)]
            profiles[f'{m}-{n}']={'control_ns':base,'candidate_ns':patch,'paired_ratios':ratios,'median_ratio':statistics.median(ratios)}
    gate=(profiles['thread-8']['median_ratio']<=.95 and sum(r<1 for r in profiles['thread-8']['paired_ratios'])>=2 and profiles['thread-1']['median_ratio']<=1.05 and profiles['process-8']['median_ratio']<=1.05)
    return {'profiles':profiles,'gate_passed':gate}

ORDER=(('control',1),('candidate',1),('candidate',2),('control',2),('control',3),('candidate',3))

if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--runs',type=Path,required=True)
    p.add_argument('--offline',action='store_true')
    for name in ('control','candidate','initrd','private-disk','data','root'):
        p.add_argument('--'+name,type=Path)
    p.add_argument('--cpus',default='60-85');p.add_argument('--node',type=int,default=0)
    args=p.parse_args()
    if not args.offline:
        for name in ('control','candidate','initrd','private_disk','data','root'):
            if getattr(args,name) is None:p.error('missing '+name)
        runner=args.root/'venuos/results/shared-mm-20261203/replay/runner.py'
        env={**os.environ,'SHARED_MM_ROOT':str(args.root.resolve()),'SHARED_MM_DATA':str(args.data.resolve())}
        for arm,index in ORDER:
            subprocess.run([sys.executable,str(runner),'--disk',str(args.private_disk),'--kernel',str(getattr(args,arm)),
                            '--initrd',str(args.initrd),'--out',str(args.runs/f'{arm}-{index}'),'--round',str(index),
                            '--source','b3c9a40b/'+arm,'--node',str(args.node),'--cpus',args.cpus],env=env,check=True)
    print(json.dumps(report(args.runs),indent=2))
