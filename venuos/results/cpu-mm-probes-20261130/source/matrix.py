#!/usr/bin/env python3
"""Run three serial interleaved pairs per ISA after calibration."""
import argparse
import datetime
import importlib.util
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('micro_run', HERE / 'run.py')
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--output', type=Path, required=True)
parser.add_argument('--scale', type=int, default=4)
parser.add_argument('--policy', choices=['default', 'nohuge'], default='default')
parser.add_argument('--resume', action='store_true')
parser.add_argument('--resume-reason')
args = parser.parse_args(); out = args.output.resolve()
plan = [(sample, arch, kind) for sample in range(1, 4)
        for arch in ['rv64', 'la64']
        for kind in ((['linux','venuos'] if sample % 2 else ['venuos','linux'])
                     if arch == 'rv64' else
                     (['venuos','linux'] if sample % 2 else ['linux','venuos']))]
state = dict(state='running', started=datetime.datetime.now().astimezone().isoformat(),
             scale=args.scale, policy=args.policy, schedule=plan, completed=[])
status = out / ('matrix-' + args.policy + '.json')
if status.exists():
    if not args.resume or not args.resume_reason:
        raise ValueError('existing matrix requires --resume and a recorded --resume-reason')
    previous = runner.read(status)
    if previous['state'] != 'failed' or previous['scale'] != args.scale or previous['policy'] != args.policy:
        raise ValueError('resume requires a failed matrix with identical work parameters')
    if previous['schedule'] != [list(row) for row in plan]:
        raise ValueError('resume schedule differs')
    for index, name in enumerate(previous['completed']):
        result = runner.read(Path(name) / 'results.json')
        sample, arch, kind = plan[index]
        if not result['passed'] or (result['sample'], result['arch'], result['system']) != (sample, arch, kind):
            raise ValueError('completed runs do not match the schedule prefix')
    state = previous
    state.setdefault('resume_history', []).append(dict(
        error=state.pop('error', None), reason=args.resume_reason,
        resumed=datetime.datetime.now().astimezone().isoformat(),
        retained_completed=list(state['completed']),
    ))
    state['state'] = 'running'
elif args.resume:
    raise ValueError('no failed matrix to resume')
runner.write(status, state)
try:
    # A completed prefix proves the preceding prepare builds already finished.
    for arch in ([] if state['completed'] else ['rv64', 'la64']):
        command = ['cargo','xtask','starry','build','--arch', 'riscv64' if arch == 'rv64' else 'loongarch64','-c',str(runner.CONFIGS[arch])]
        with (out / ('prebuild-' + arch + '.log')).open('w') as log:
            subprocess.run(command,cwd=runner.ROOT,stdout=log,stderr=subprocess.STDOUT,check=True)
    for sample, arch, kind in plan[len(state['completed']):]:
        state['current'] = dict(sample=sample, arch=arch, system=kind); runner.write(status,state)
        run = runner.run_one(out,arch,kind,sample,args.scale,args.policy,'all',None)
        state['completed'].append(str(run)); runner.write(status,state)
    state.update(state='complete',finished=datetime.datetime.now().astimezone().isoformat())
    runner.write(status,state)
except BaseException as error:
    state.update(state='failed',error=repr(error));runner.write(status,state);raise
