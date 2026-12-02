"""Confirm the judge result and estimate an optimistic clearing-only time budget."""
import argparse, json, statistics, re
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('run',type=Path);p.add_argument('calibration',type=Path);a=p.parse_args()
d=a.run;lines=(d/'rv64-1/console.log').read_text(errors='replace').splitlines()
assert lines.count('BUILDSTORM_SCRIPT_EXIT=0')==1
assert len([l for l in lines if l.startswith('BUILDSTORM_TOOLCHAIN ok')])==1
assert len([l for l in lines if l.startswith('BUILDSTORM_MINIBUILD ok')])==1
compile=[re.fullmatch(r'BUILDSTORM_COMPILE mode=multi ok=true elapsed_s=([0-9.]+) cores=8 bytes=(\d+) arch=riscv64',l) for l in lines]
compile=[m for m in compile if m];assert len(compile)==1 and int(compile[0][2])>=500000
judge=json.loads((d/'rv64-1/result.json').read_text());assert judge['ok'] and judge['script_exit']==0
cs=[list(map(int,l.split())) for l in (d/'counts.txt').read_text().splitlines()]
assert len(cs)==15 and {(w,s,k) for w,s,k,n,z in cs}=={(0,s,k) for s in range(5) for k in range(3)}
sizes=(4096,2097152)
assert all(k==2 or z==n*sizes[k] for w,s,k,n,z in cs)
cal=json.loads(a.calibration.read_text())
observed_2m=sum(n for w,s,k,n,z in cs if s in (0,1) and k==1)
observed_4k=sum(n for w,s,k,n,z in cs if s in (0,1) and k==0)
all_2m=sum(n for w,s,k,n,z in cs if k==1)
ng=cal['native']['records']['policy']
work_ns=statistics.median((c-b)/16 for c,b in zip(ng['control_ns'],ng['candidate_ns']))
screen_ns=cal['screen']['2097152']['scalar_8_stores']['ns_saved_per_clear_median']
items=['new_anon_frame','cow_zero_source','file_prefix','file_suffix','other_memset']
print(json.dumps({'source':'b3c9a40b competition baseline; one original full script with markers; never use profiled elapsed time as uninstrumented speed',
 'official_script_exit':0,'judge':(d/'rv64-1/judge.txt').read_text(),'by_site':{items[s]:{str(sizes[k]) if k<2 else 'other':dict(count=n,bytes=z) for w,s0,k,n,z in cs if s==s0}for s in range(5)},
 'observed_clear_4k':observed_4k,'observed_clear_2m':observed_2m,'all_memset_2m_for_coverage_ceiling':all_2m,
 'estimated_aggregate_saved_if_observed_2m_clear_optimized_s':{'single_worker_workload':observed_2m*work_ns/1e9,'direct_instruction_screen':observed_2m*screen_ns/1e9},
 'optimistic_if_every_2m_memset_could_benefit_s':all_2m*screen_ns/1e9,
 'denominator':'All script stages counted, 8 guest harts. Sum of modeled clearing time excludes CPU parallelism, overlap, scheduler behavior, and code layout. Neither an exact wall-clock bound nor an official speedup.'},indent=2))
