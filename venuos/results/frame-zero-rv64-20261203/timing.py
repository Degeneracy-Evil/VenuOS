import argparse, hashlib, json, os, statistics, subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('root',type=Path);p.add_argument('runs',type=Path);p.add_argument('--offline',action='store_true');p.add_argument('--control',type=Path);p.add_argument('--candidate',type=Path);p.add_argument('--initrd',type=Path);p.add_argument('--disk',type=Path);a=p.parse_args()
arms={'A':a.control,'B':a.candidate};rows={};common=None;kernel_by_arm={}
for cell in ('A1','B1','B2','A2','A3','B3'):
 arm=cell[0];out=a.runs/cell
 if not a.offline:
  subprocess.run(['python3',str(a.runs/'run.py'),str(a.root),str(a.disk),str(arms[arm]),str(a.initrd),str(out)],check=True)
 r=json.loads((out/'result.json').read_text())
 assert r['plugin'] is None and r['console']==hashlib.sha256((out/'console.log').read_bytes()).hexdigest()
 assert kernel_by_arm.setdefault(arm,r['kernel'])==r['kernel']
 pl=r['placement'];config=(r['initrd'],r['qemu'],pl['node'],pl['vcpu_cpus'],pl['emulator_cpus'])
 assert common in (None,config);common=config
 for name in ('policy','base','file'):rows[cell,name]=statistics.mean(x['ns'] for x in r['rows'] if x['name']==name)
records={}
for name in ('policy','base','file'):
 b,c=([rows[arm+str(i),name] for i in (1,2,3)] for arm in ('A','B'));ratios=[y/x for x,y in zip(b,c)]
 records[name]={'control_ns':b,'candidate_ns':c,'ratios':ratios,'median':statistics.median(ratios)}
g=json.loads((a.runs/'gates.json').read_text())['selected_if']
gate=records['policy']['median']<=g['policy_median_ratio_max'] and sum(r<1 for r in records['policy']['ratios'])>=g['policy_improved_min_pairs'] and records['base']['median']<=g['base_median_ratio_max'] and records['file']['median']<=g['file_control_median_ratio_max']
print(json.dumps(dict(records=records,kernels=kernel_by_arm,gate=gate),indent=2))
