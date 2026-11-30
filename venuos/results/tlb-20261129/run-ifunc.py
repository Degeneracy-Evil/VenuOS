#!/usr/bin/env python3
"""Use an isolated library branch change to distinguish userspace memcpy cost."""
import argparse
import copy
import importlib.util
import json
from pathlib import Path
import sys
import subprocess

ROOT=Path('/home/wzy/Venuos')
HERE=Path(__file__).resolve().parent
sys.path.insert(0,str(ROOT/'venuos/scripts'))
source=ROOT/'venuos/logs/linux-comparison-rv12-20261127/run.py'
spec=importlib.util.spec_from_file_location('reference_runner',source)
runner=importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)
parser=argparse.ArgumentParser()
parser.add_argument('--system',choices=('linux','venuos'),required=True)
parser.add_argument('--mode',choices=('smoke','fast','generic'),required=True)
parser.add_argument('--cpu-svvptc',choices=('default','on','off'),default='default')
parser.add_argument('--output',type=Path,required=True)
args=parser.parse_args()
runner.OUT=args.output.resolve()
runner.OUT.mkdir(exist_ok=False)
plan=copy.deepcopy(json.loads((source.parent/'plan.json').read_text()))
if args.system=='venuos':
    candidate=ROOT/'venuos/logs/timer-sstc-20261127/candidate'
    plan['inputs']['rv64']['venuos']=dict(directory=str(candidate),manifest=json.loads((candidate/'manifest.json').read_text()))
image=json.loads((HERE/'ifunc-input.json').read_text())
if args.mode!='smoke':
    system_input=HERE/'system-ifunc-input.json'
    if not system_input.exists():
        subprocess.run(['python3',str(HERE/'prepare-system-ifunc.py')],check=True)
    system_data=json.loads(system_input.read_text())
    image={**image,**system_data['system_images'][args.mode], 'system_libc_patch':True, 'system_input':system_data}

asset=plan['inputs']['rv64'][args.system]['manifest']['assets']['rv64']
asset.update(image=image['image'],image_sha256=image['sha256'])
original=runner.base.run_round

def wrapped(output,manifest,arch,number,timeout,**kwargs):
    if args.cpu_svvptc!='default':
        assert args.system=='linux' and args.mode=='generic'
        command=list(kwargs['qemu_command'])
        index=command.index('-cpu')+1
        assert command[index]=='rv64'
        command[index]='rv64,svvptc='+args.cpu_svvptc
        kwargs['qemu_command']=command
        manifest.update(cpu_svvptc=args.cpu_svvptc,qemu_cpu=command[index])
    # Preserve probe failure at the outermost guest-command exit status.
    probes=('/venuos-user-capabilities && '
            'LD_LIBRARY_PATH=/venuos-ifunc-generic /venuos-user-capabilities && '
            'LD_LIBRARY_PATH=/venuos-ifunc-fast /venuos-user-capabilities')
    if args.cpu_svvptc!='default':
        check='grep -q svvptc /proc/cpuinfo'
        if args.cpu_svvptc=='off':check='! '+check
        probes+=' && mkdir -p /proc && (mount -t proc proc /proc 2>/dev/null || test -r /proc/cpuinfo) && echo VENUOS_CPU_FEATURES && cat /proc/cpuinfo && ('+check+')'
    guest=probes+' && echo IFUNC_SELECTION_SMOKE_PASS'
    if args.mode!='smoke':
        guest=probes+' && /bin/sh /glibc/buildstorm_testcode.sh'
    manifest.update(measurement='userspace-glibc-ifunc-diagnostic',instrumented=False,
        altered_userspace=True,official_workload=args.mode!='smoke',guest_command=guest,
        ifunc_mode=args.mode,ifunc_input=image,driver_sha256=runner.base.sha256(Path(__file__)))
    runner.base.write_json(output/'manifest.json',manifest)
    if args.mode=='generic':
        import hmp_stats
        manifest['measurement']='userspace-ifunc-with-outside-window-jit-statistics'
        result=hmp_stats.run(runner.base,original,output,manifest,arch,number,timeout,**kwargs)
    else:
        result=original(output,manifest,arch,number,timeout,**kwargs)
    console=(output/f'{arch}-{number}/console.log').read_text()
    assert console.count('USER_IFUNC_PROBE_PASS cases=1088')==3
    for offset in ('0x83bf6','0x83c90'):
        assert f'offset={offset}' in console
    assert result['ok']
    if args.cpu_svvptc!='default':
        import re
        isa=re.findall(r'^isa\s*:\s*([^\r\n]+)',console,re.M)
        assert len(isa)==12,isa
        assert all(('svvptc' in line.split('_'))==(args.cpu_svvptc=='on') for line in isa)
        runner.base.write_json(output/'cpu-feature-audit.json',dict(svvptc=args.cpu_svvptc,isa=isa))
    return result

runner.base.run_round=wrapped
runner.base.write_json(runner.OUT/'plan.json',plan)
try:
    row=runner.run_one(plan,dict(arch='rv64',variant=args.system,round=1))
    runner.base.write_json(runner.OUT/'completed.json',row)
    runner.base.write_json(runner.OUT/'status.json',dict(state='complete',mode=args.mode,result=row['result']))
    print(json.dumps(row['result']))
except BaseException as error:
    runner.base.write_json(runner.OUT/'status.json',dict(state='failed',error=repr(error)))
    raise
