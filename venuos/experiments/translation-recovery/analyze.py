#!/usr/bin/env python3
"""Compare ISA-normalized native results and separate the STLB diagnostic."""
import argparse
import json
from pathlib import Path
import statistics

parser=argparse.ArgumentParser(description=__doc__);parser.add_argument('--output',type=Path,required=True)
args=parser.parse_args();out=args.output.resolve();read=lambda p:json.loads(p.read_text())
paths=[]
for p in sorted(out.glob('batch-*.json')):
    plan=read(p);assert plan['state']=='complete';paths.extend(Path(name) for name in plan['completed'])
assert len(paths)==12 and len(set(paths))==12
prepared=read(out/'prepared.json');data={};metadata={};checks={};order=None;clock=[]
for path in paths:
    result=read(path/'results.json');assert result['passed'] and len(result['rows'])==35 and result['rounds']==1000
    arch,system,sample=result['arch'],result['system'],result['sample']
    current=[r['case'] for r in result['rows']]
    if order is None:order=current
    assert current==order
    events=read(path/'events.json');meta=next(json.loads(e['line'].split(' ',1)[1]) for e in events if e['line'].startswith('MICRO_META '))
    assert meta['cpu']==0 and meta['thp_disabled'] and meta['rounds']==1000
    metadata[path.name]=dict(meta=meta,worksets=[json.loads(e['line'].split(' ',1)[1]) for e in events if e['line'].startswith('MICRO_WORKSET ')])
    begins={e['line'].split(' ',1)[1]:e['host_s'] for e in events if e['line'].startswith('MICRO_BEGIN ')}
    for row in result['rows']:
        key=(arch,sample,row['case']);value=(row['operations'],row['loads'],row['bytes'],row['check'])
        assert checks.setdefault(key,value)==value
        data.setdefault((arch,system,row['case']),[]).append(row)
        end=next(e['host_s'] for e in events if e['line'].startswith('MICRO_RESULT ') and json.loads(e['line'].split(' ',1)[1])['case']==row['case'])
        clock.append(dict(run=path.name,case=row['case'],guest_s=row['ns']/1e9,host_s=end-begins[row['case']]))
    launch=read(path/'qemu-actual.json');argv=launch['args'];asset=prepared['inputs'][arch][system]['manifest']['assets'][arch]
    assert launch['qemu_sha256']==asset['qemu_sha256']
    assert not set(argv).intersection(('-gdb','-plugin','-icount'))
    assert argv[argv.index('-smp')+1]=='12' and argv[argv.index('-m')+1]=='8G'
    assert argv[argv.index('-cpu')+1]==('rv64,svvptc=on' if arch=='rv64' else 'la464')
    assert any('snapshot=on' in x and prepared['images'][arch]['path'] in x for x in argv)
    if system=='venuos':
        assert launch['kernel_sha256' if arch=='rv64' else 'efi_sha256']==asset['kernel_sha256']['starryos.bin']
        if arch=='rv64':assert launch['initrd_sha256']==asset['kernel_sha256']['starryos.initramfs.cpio']
        else:
            assert launch['firmware_sha256']==asset['kernel_sha256']['code.fd']
            assert launch['vars_before_sha256']==asset['kernel_sha256']['vars-template.fd']
    else:assert launch['kernel_sha256']==asset['kernel_sha256']['linux.kernel']
    affinity=read(path/'affinity.json');assert affinity['vcpu_cpus']==list(range(90,114,2)) and affinity['emulator_cpus']==[114,116]
    assert read(path/'process.json')['returncode']==0 and read(path/'cache-precondition.json')['remaining_bytes']==0
rows=[]
for case in order:
    row=dict(case=case,architectures={})
    for arch in ['rv64','la64']:
        systems={}
        for system in ['venuos','linux']:
            samples=sorted(data[arch,system,case],key=lambda r:r['sample']);assert [r['sample'] for r in samples]==[1,2,3]
            values=[r['ns']/1e6 for r in samples]
            systems[system]=dict(samples=samples,median_ms=statistics.median(values),range_ms=[min(values),max(values)])
        row['architectures'][arch]=dict(systems=systems,venuos_over_linux=systems['venuos']['median_ms']/systems['linux']['median_ms'])
    row['relative_ratio_rv_over_la']=row['architectures']['rv64']['venuos_over_linux']/row['architectures']['la64']['venuos_over_linux'];rows.append(row)
summary=dict(rows=rows,metadata=metadata,host_clock_checks=clock,native_runs=12,native_measurements=420,scope='Three serial interleaved pairs per ISA. Ratios of ratios compare deviations from same-ISA Linux; they do not assign BuildStorm costs. Workset page size/layout and current selected kernel policies differ explicitly. No kernel source changes.')
(out/'summary.json').write_text(json.dumps(summary,indent=2)+'\n')
table=['| 条件 | RV Venuos/ms | RV Linux/ms | RV V/L | LA Venuos/ms | LA Linux/ms | LA V/L | RV/LA 比值之比 |','| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |']
for row in rows:
    cells=[]
    for arch in ['rv64','la64']:
        a=row['architectures'][arch];cells.extend(f"{a['systems'][s]['median_ms']:.3f}" for s in ['venuos','linux']);cells.append(f"{a['venuos_over_linux']:.3f}")
    cells.append(f"{row['relative_ratio_rv_over_la']:.3f}");table.append('| `'+row['case']+'` | '+' | '.join(cells)+' |')
(out/'table.md').write_text('\n'.join(table)+'\n');print('\n'.join(table))
plan_path=out/'observe/treatment-plan.json'
if plan_path.exists():
    plan=read(plan_path);assert plan['state']=='complete' and len(plan['completed'])==6
    controls={};snapshots=[]
    for name in plan['completed']:
        path=Path(name);result=read(path/'results.json');assert result['passed'] and len(result['rows'])==35
        treatment=read(path/'stlb-treatment.json');observer=read(path/'treatment-observer-passed.json');state=read(path/'host-snapshot.json')
        assert treatment['passed'] and treatment['before']==12 and treatment['after'] in [12,14]
        ps=treatment['after'];assert observer['passed'] and observer['all_pauses_before_timers'] and state['csr']['CSR_STLBPS']==ps
        assert read(path/'process.json')['returncode']==0
        for row in result['rows']:
            assert checks['la64',result['sample'],row['case']]==(row['operations'],row['loads'],row['bytes'],row['check'])
            controls.setdefault((ps,row['case']),[]).append(row)
        snapshots.append(dict(run=str(path.relative_to(out)),stlb_ps=ps,architectural_target_coverage=state['architectural_target_coverage'],architectural_valid_ps_histogram=state['architectural_valid_ps_histogram']))
    compared=[]
    for case in order:
        conditions={}
        for ps in [12,14]:
            samples=sorted(controls[ps,case],key=lambda r:r['sample']);assert len(samples)==3
            values=[r['ns']/1e6 for r in samples];conditions[str(ps)]=dict(samples=samples,median_ms=statistics.median(values),range_ms=[min(values),max(values)])
        compared.append(dict(case=case,conditions=conditions,ps14_over_ps12=conditions['14']['median_ms']/conditions['12']['median_ms']))
    (out/'treatment-summary.json').write_text(json.dumps(dict(rows=compared,snapshots=snapshots,scope='Six paired diagnostic controls. Same official QEMU and frozen Linux LA64 kernel; only CPU0 CSR_STLBPS is assigned before all benchmark timers. Debugger pauses also precede the large-workset timer. Never substituted for native/default results or official scores.'),indent=2)+'\n')
    for row in compared:
        if row['case'] in ['p256_s16384_none','p256_s16384_thread','p256_s16384_process','p64_s4096_none']:
            print('TREATMENT',row['case'],row['conditions']['12']['median_ms'],row['conditions']['14']['median_ms'],row['ps14_over_ps12'])
