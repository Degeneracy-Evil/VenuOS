"""Recalculate timing decisions and calibrated site counts from the serial and plugin output."""
import argparse, hashlib, json, re, statistics, subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('evidence',type=Path);args=p.parse_args();d=args.evidence
def lines(path):return path.read_text(errors='replace').splitlines()
def rows(path):
 ls=lines(path);assert ls.count('FRAME_PASS')==ls.count('FAULT_PLAN_EXIT=0')==1
 rows=[dict(name=m[1],round=int(m[2]),ns=int(m[3]),sum=int(m[4])) for line in ls if (m:=re.fullmatch(r'FRAME_RESULT name=(base|policy|file) round=([01]) ns=(\d+) sum=(\d+)',line))]
 assert [(x['name'],x['round']) for x in rows]==[('base',0),('policy',0),('file',0),('policy',1),('base',1),('file',1)]
 assert all(x['ns']>0 and x['sum']==(509256 if x['name']=='file' else 598016) for x in rows)
 return rows
for cell in ('A1','B1','B2','A2','A3','B3'):
 r=json.loads((d/cell/'result.json').read_text());assert rows(d/cell/'console.log')==r['rows']
 f=d/cell/'placement.json';assert json.loads(f.read_text())==r['placement']
screen=[]
for b in range(1,4):
 ls=lines(d/f'screen-{b}.log');assert ls.count('ZERO_PASS')==1 and any('OpenSBI v1.5.1' in q for q in ls)
 rs=[dict(method=int(m[1]),size=int(m[2]),round=int(m[3]),ticks=int(m[4]),boot=b) for l in ls if (m:=re.fullmatch(r'ZERO method=(\d) size=(\d+) round=(\d) ticks=(\d+)',l))]
 assert {(r['method'],r['round'],r['size']) for r in rs}=={(i,j,k) for i in range(3) for j in range(3) for k in (4096,2097152)}
 assert len(rs)==18
 screen+=rs
measurement={}
for size in (4096,2097152):
 x={(r['boot'],r['round'],r['method']):r['ticks'] for r in screen if r['size']==size}
 methods={}
 for m,name in ((1,'cbo_zero'),(2,'scalar_8_stores')):
  ratios=[x[b,r,m]/x[b,r,0] for b in (1,2,3) for r in (0,1,2)]
  saved=[(x[b,r,0]-x[b,r,m])*100/(64*1024*1024//size) for b in (1,2,3) for r in (0,1,2)]
  methods[name]={'paired_ratios':ratios,'median':statistics.median(ratios),'ns_saved_per_clear_median':statistics.median(saved)}
 measurement[str(size)]=methods
pr=rows(d/'profile-4/console.log')
cs=[[int(x) for x in line.split()] for line in lines(d/'profile-4/counts.txt')]
assert len(cs)==90
per=[]
for wi,r in enumerate(pr):
 data=[[s,b,n,z] for w,s,b,n,z in cs if w==wi];assert {(s,b) for s,b,n,z in data}=={(s,b) for s in range(5) for b in range(3)}
 covered=[(b,n,z) for s,b,n,z in data if s==0 and n]
 if r['name']=='file':assert not covered
 else:assert covered==([(0,8192,32*1024*1024)] if r['name']=='base' else [(1,16,32*1024*1024)])
 per.append(dict(name=r['name'],round=r['round'],checked_calls=covered))
native=json.loads(subprocess.check_output(['python3',str(Path(__file__).with_name('timing.py')),'.',str(d),'--offline']))
print(json.dumps(dict(screen=measurement,calibrated=per,native=native),indent=2))
