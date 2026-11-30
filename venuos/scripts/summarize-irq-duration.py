#!/usr/bin/env python3
"""Archive validated paired IRQ profiles and compare their identical boundaries."""
import argparse
import csv
import importlib
import json
from pathlib import Path
import shutil

profile=importlib.import_module('profile-irq-duration')
base=profile.base


def cpu_envelope(run, phases):
    begin,end=phases['compile_begin_s'],phases['compile_end_s']
    rows=list(csv.DictReader((run/'host.tsv').open(),delimiter='\t'))
    total=0.0
    for previous,current in zip(rows,rows[1:]):
        low=max(begin,float(previous['elapsed_s']))
        high=min(end,float(current['elapsed_s']))
        if high>low:total+=(high-low)*float(current['cpu_percent'])/100
    return total


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--logs',type=Path,required=True)
    parser.add_argument('--output',type=Path,required=True)
    args=parser.parse_args()
    logs,output=args.logs.resolve(),args.output.resolve()
    output.mkdir(parents=True,exist_ok=False)
    result={}
    for arch in ('rv64','la64'):
        directory=logs/f'full-{arch}'
        saved=json.loads((directory/'summary.json').read_text())
        raw=json.loads((directory/'durations.json').read_text())
        manifest=json.loads((directory/'manifest.json').read_text())
        assert saved['result']['ok'] and saved['result']['script_exit']==0
        cache=json.loads((directory/'cache-precondition.json').read_text())
        assert cache['history_bytes'][-2:]==[0,0] and cache['remaining_bytes']==0
        checked=profile.aggregate(raw)
        assert [{k:v for k,v in p.items() if k!='path'} for p in saved['paths']]==json.loads(json.dumps(checked))
        assert all(p['parent']==0 for c in raw['cpus'] for p in c['paths'] if p['fn']==0)
        assert base.sha256(directory/'durations.json')==saved['raw_sha256']
        target=output/arch
        target.mkdir()
        for name in ('summary.json','durations.json','manifest.json','sites.tsv','cache-precondition.json'):
            shutil.copy2(directory/name,target/name)
        run=directory/f'{arch}-1'
        for name in ('result.json','affinity.json','guest-command.txt'):
            shutil.copy2(run/name,target/name)
        (target/'judge.txt').write_text('\n'.join(line.rstrip() for line in (run/'judge.txt').read_text().splitlines())+'\n')
        paths=saved['paths']
        assert [p['path_ids'] for p in paths]==[[0],[0,1],[0,1,2]]
        host_cpu=cpu_envelope(run,saved['result']['phases'])
        console=(run/'console.log').read_text(errors='replace')
        faults=[]
        for marker in ('VENUOS_VMSTAT_BEFORE','VENUOS_VMSTAT_AFTER'):
            assert console.count(marker)==1
            faults.append(int(console.split(marker)[1].split('pgfault ',1)[1].splitlines()[0]))
        assert faults[1]>=faults[0]
        result[arch]=dict(kernel_sha256=manifest['assets'][arch]['kernel_sha256']['starryos'],
            qemu_sha256=manifest['assets'][arch]['qemu_sha256'],
            qemu_version=manifest['assets'][arch]['qemu_version'],
            root_calls=paths[0]['completed'],pgfault_delta=faults[1]-faults[0],timer_cpu_s=paths[0]['cpu_ns']/1e9,
            timer_raw_cpu_s=paths[0]['raw_cpu_ns']/1e9,
            timer_wall_s=paths[0]['wall_ns']/1e9,
            probe_cpu_s=saved['probe_cpu_s'],host_window_s=saved['host_window_s'],
            qemu_cpu_s_compile_envelope_estimate=host_cpu,
            timer_fraction_qemu_cpu_estimate=paths[0]['cpu_ns']/1e9/host_cpu,
            diagnostic_elapsed_s=saved['result']['elapsed_s'],paths=paths)
        with (target/'paths.tsv').open('w') as stream:
            fields=['path','calls','inclusive_cpu_s','exclusive_cpu_s','raw_cpu_s','mean_cpu_us','mean_wall_us']
            writer=csv.DictWriter(stream,fieldnames=fields,delimiter='\t',lineterminator='\n')
            writer.writeheader()
            for p in paths:
                writer.writerow(dict(path=' -> '.join(p['path']),calls=p['completed'],
                    inclusive_cpu_s=p['cpu_ns']/1e9,exclusive_cpu_s=p['self_cpu_ns']/1e9,
                    raw_cpu_s=p['raw_cpu_ns']/1e9,mean_cpu_us=p['mean_cpu_us'],mean_wall_us=p['mean_wall_us']))
    comparisons=[]
    for rv,la in zip(result['rv64']['paths'],result['la64']['paths']):
        comparisons.append(dict(path=rv['path'],calls_ratio=rv['completed']/la['completed'],
            mean_cpu_ratio=rv['mean_cpu_us']/la['mean_cpu_us'],
            inclusive_cpu_delta_s=(rv['cpu_ns']-la['cpu_ns'])/1e9,
            exclusive_cpu_delta_s=(rv['self_cpu_ns']-la['self_cpu_ns'])/1e9))
    result['comparison']=comparisons
    result['source_hashes']={str(p.relative_to(profile.ROOT)):base.sha256(p) for p in (
        profile.ROOT/'venuos/probes/irq-duration/plugin.c',
        profile.ROOT/'venuos/scripts/profile-irq-duration.py',
        profile.ROOT/'venuos/scripts/check-irq-duration.py',
        profile.ROOT/'venuos/scripts/analyze-irq-chains.py',Path(__file__).resolve())}
    result['archive_normalization']='judge.txt strips trailing whitespace; paths.tsv uses LF; original logs and numeric records unchanged.'
    result['limits']=[
        'One diagnostic full compile per architecture; not uninstrumented performance medians.',
        'Host vCPU-thread CPU time includes QEMU work; not guest cycles or native hardware latency.',
        'Callback body time subtracted; TCG instrumentation, register synchronization and scheduling perturbation remain.',
        'Root covers timer_irq_handler body; trap entry/exit, controller completion, other IRQs and IRQ-return scheduling are outside.',
        'Host process CPU estimate uses the serial-log compile envelope; it is not kernel-only CPU time.',
        'Qperf global host-time kernel-gated sample proportions are not directly comparable to cumulative CPU proportions.']
    base.write_json(output/'summary.json',result)
    shutil.copy2(logs/'prior-stacks-v3.json',output/'prior-stacks.json')
    shutil.copy2(logs/'toolchain.json',output/'toolchain.json')
    shutil.copy2(logs/'cold-clock-branches.json',output/'cold-clock-branches.json')
    for name in ('calibration-v2','calibration-tail'):
        shutil.copy2(logs/name/'checked.json',output/f'{name}.json')
    for arch in ('rv64','la64'):
        shutil.copy2(logs/f'smoke-{arch}{"-v2" if arch=="rv64" else ""}'/'summary.json',output/f'smoke-{arch}.json')
    print(json.dumps(dict(comparison=comparisons,totals={a:{k:v for k,v in r.items() if k!='paths'} for a,r in result.items() if a in ('rv64','la64')})),flush=True)


if __name__=='__main__':main()
