#!/usr/bin/env python3
"""Reconcile each timing sample with raw output, cache state and frozen input identity."""
import importlib
import json
import math
from pathlib import Path
import statistics
import sys
import tomllib

OUT=Path(__file__).resolve().parent
ROOT=OUT.parents[2]
sys.path.insert(0,str(ROOT/'venuos/scripts'))
base=importlib.import_module('buildstorm-baseline')
plan=json.loads((OUT/'plan.json').read_text())
assert json.loads((OUT/'experiment-status.json').read_text())['state']=='complete'
# Finish all timed runs before checksum reads can warm a fixture.
for lane in plan:
    for step in lane['rounds']:
        state=json.loads((Path(step['output'])/'status.json').read_text())
        assert state['state']=='complete' and state['result']['ok']
source={name:json.loads((OUT/f'prepared-{name}/manifest.json').read_text()) for name in ('control','candidate')}
assert source['control']['commit']==source['candidate']['commit']
configs={name:tomllib.loads((OUT/f'prepared-{name}/build-config.toml').read_text()) for name in source}
assert set(configs['candidate']['features'])-set(configs['control']['features'])=={'starry-kernel/venuos-fault-around'}
assert not set(configs['control']['features'])-set(configs['candidate']['features'])
assert {k:v for k,v in configs['control'].items() if k!='features'}=={k:v for k,v in configs['candidate'].items() if k!='features'}
for name,manifest in source.items():
    assert manifest['source_worktree']['dirty'] is False
    assert not any('metrics' in f for f in configs[name]['features'])
    base.verify_kernel_files(OUT/f'prepared-{name}/assets/la64',manifest['assets']['la64'])
rows=[]
pairs=[]
reserved=[]
products=set()
for lane in plan:
    image=Path(lane['image']['path'])
    stat=image.stat()
    assert (stat.st_dev,stat.st_ino,stat.st_size)==(lane['image']['device'],lane['image']['inode'],lane['image']['size'])
    assert base.sha256(image)==lane['image']['sha256']
    placements=[]
    values={}
    host_values={}
    for step in lane['rounds']:
        run=Path(step['output'])
        manifest=json.loads((run/'manifest.json').read_text())
        status=json.loads((run/'status.json').read_text())
        result=status['result']
        assert result['script_exit']==0 and not result['timeout']
        assert manifest['official_workload'] and manifest['guest_command']=='/bin/sh /glibc/buildstorm_testcode.sh'
        assert manifest['assets']['la64']['smp']==12 and manifest['assets']['la64']['memory']=='8G'
        console=(run/'la64-1/console.log').read_text(errors='replace')
        matches=base.COMPILE.findall(console)
        assert len(matches)==1 and base.EXIT.findall(console)==['0']
        elapsed,cores,product=matches[0]
        assert float(elapsed)==result['elapsed_s'] and int(cores)==12 and int(product)>=500000
        products.add(int(product))
        residency=json.loads((run/'cache-residency.json').read_text())
        assert residency['before_qemu']==0 and 'timed_compile_begin' in residency
        affinity=json.loads((run/'la64-1/affinity.json').read_text())
        assert affinity['state']=='exited' and affinity['reserved_cpus']==lane['cpus'] and affinity['node']==0
        command=affinity['command']
        assert command[command.index('-accel')+1]=='tcg,thread=multi'
        assert any(f'file={image},snapshot=on' in arg for arg in command)
        placements.append({k:affinity[k] for k in ('reserved_cpus','vcpu_cpus','emulator_cpus')})
        wall=result['phases']['compile_end_s']-result['phases']['compile_begin_s']
        values[step['variant']]=float(elapsed)
        host_values[step['variant']]=wall
        rows.append(dict(pair=lane['name'],variant=step['variant'],directory=str(run),
            elapsed_s=float(elapsed),host_timed_s=wall,residency=residency,artifact_bytes=int(product),
            console_sha256=base.sha256(run/'la64-1/console.log'),
            affinity_sha256=base.sha256(run/'la64-1/affinity.json'),
            physical_cpu_reservation=lane['cpus']))
    assert placements[0]==placements[1]
    reserved.append(set(lane['cpus']))
    pairs.append(dict(pair=lane['name'],ran_first=lane['rounds'][0]['variant'],**values,
        elapsed_reduction_percent=100*(1-values['candidate']/values['control']),
        host_elapsed_reduction_percent=100*(1-host_values['candidate']/host_values['control']),
        log_ratio=math.log(values['candidate']/values['control'])))
assert len(products)==1 and len(rows)==6
assert sum(map(len,reserved))==len(set().union(*reserved))
samples={name:[row['elapsed_s'] for row in rows if row['variant']==name] for name in source}
assert all(len(values)==3 for values in samples.values())
means={name:statistics.mean(values) for name,values in samples.items()}
medians={name:statistics.median(values) for name,values in samples.items()}
gains=[row['elapsed_reduction_percent'] for row in pairs]
order_logs=[statistics.mean(row['log_ratio'] for row in pairs if row['ran_first']==name) for name in source]
report=dict(source_commit=source['control']['commit'],instrumentation=False,
    completed_runs=6,samples_s=samples,means_s=means,medians_s=medians,pairs=pairs,
    mean_elapsed_reduction_percent=100*(1-means['candidate']/means['control']),
    median_elapsed_reduction_percent=100*(1-medians['candidate']/medians['control']),
    mean_paired_elapsed_reduction_percent=statistics.mean(gains),
    sd_paired_elapsed_reduction_percent=statistics.stdev(gains),
    order_balanced_elapsed_reduction_percent=100*(1-math.exp(statistics.mean(order_logs))),
    mean_host_elapsed_reduction_percent=statistics.mean(row['host_elapsed_reduction_percent'] for row in pairs),
    all_starting_image_cache_residency_bytes=0,all_raw_results_reconciled=True,
    paired_placements_identical=True,parallel_cpu_reservations_disjoint=True,
    artifact_bytes=products.pop(),runs=rows,
    caveat='Three paired runs are a development measurement. Groups share a host socket and other host activity can contribute noise. '
        'Lane 1 started later after a cache-precondition retry that occurred before QEMU launch.')
base.write_json(OUT/'analysis.json',report)
print(json.dumps({k:v for k,v in report.items() if k not in ('runs',)},indent=2))
