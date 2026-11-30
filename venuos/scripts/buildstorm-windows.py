#!/usr/bin/env python3
"""Run serial bounded observation windows on frozen BuildStorm inputs."""
import argparse
import importlib
import json
import os
import re
from pathlib import Path
import signal
import subprocess
import sys
import time

profile = importlib.import_module('buildstorm-profile')
base = profile.base


def interrupted(signum, _frame):
    raise KeyboardInterrupt(f'signal {signum}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--prepared', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--arch', choices=base.TARGETS, default='la64')
    parser.add_argument('--starts', type=int, nargs='+', default=[30, 700, 1250])
    parser.add_argument('--seconds', type=int, default=30)
    args = parser.parse_args()
    if args.output.exists() or not 1 <= args.seconds <= 60 or any(not 0 <= s <= 14400 for s in args.starts):
        parser.error('use a new output directory, starts 0..14400 and duration 1..60 seconds')
    if len(set(args.starts)) != len(args.starts):
        parser.error('window starts must be unique')
    output = args.output.resolve()
    prepared = args.prepared.resolve()
    manifest = json.loads((prepared/'manifest.json').read_text())
    output.mkdir(parents=True)
    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGINT, interrupted)
    completed = []
    placement = None
    base.write_json(output/'plan.json', dict(source_commit=manifest['commit'], prepared=str(prepared),
        arch=args.arch, starts=args.starts, duration_seconds=args.seconds,
        note='Independent complete workload per window; stop the batch on the first invalid capture.'))
    try:
        for start in args.starts:
            name = f'window-{start}'
            base.write_json(output/'status.json', dict(state='running', pid=os.getpid(), window=name,
                completed=completed, updated=time.strftime('%Y-%m-%dT%H:%M:%S%z')))
            print(f'{time.ctime()} starting {name}', flush=True)
            result = profile.run(output/name, prepared, args.arch, 'observe', 19, (start,args.seconds))
            directory = output/name/f'{args.arch}-1'
            actual = json.loads((directory/'affinity.json').read_text())
            current = {k:actual[k] for k in ('node','vcpu_cpus','emulator_cpus','reserved_cpus')}
            if placement is not None and current != placement:
                raise RuntimeError('CPU placement changed between windows')
            placement = current
            analysis = output/name/'analysis'
            with (output/name/'analysis.log').open('w') as log:
                subprocess.run([sys.executable,str(base.ROOT/'venuos/scripts/analyze-observations.py'),
                    str(directory/'console.log'),'--output',str(analysis),
                    '--arch',base.TARGETS[args.arch][2],
                    '--kernel-elf',str(prepared/'assets'/args.arch/'starryos'),
                    '--image',manifest['assets'][args.arch]['image']],
                    cwd=base.ROOT,stdout=log,stderr=subprocess.STDOUT,check=True)
            report = json.loads((analysis/'report.json').read_text())
            duration = report['window_ns']/1e9
            with (directory/'console.log').open() as stream:
                plan = next((re.match(r'VENUOS_WINDOW_PLAN origin_ns=(\d+) start_seconds=(\d+) duration_seconds=(\d+)', line)
                             for line in stream if line.startswith('VENUOS_WINDOW_PLAN ')), None)
            if plan is None or (int(plan[2]),int(plan[3])) != (start,args.seconds):
                raise RuntimeError('missing or mismatched guest window plan')
            actual_start = (report['metadata']['begin_ns']-int(plan[1]))/1e9
            if not start <= actual_start <= start+2:
                raise RuntimeError('capture did not start at the requested offset')
            if (report['metadata']['format'] != 2 or report['cpu_samples'] == 0
                    or not args.seconds <= duration <= args.seconds + 2):
                raise RuntimeError('window duration/schema/CPU sample validation failed')
            completed.append(dict(window=name, official_result=result, samples=report['cpu_samples'],
                events=report['events_in_window'], duration_seconds=duration,
                boundary=report['window_boundary_counts'], unknown=report['scheduler_unknown_transitions']))
            base.write_json(output/'completed.json', completed)
        base.write_json(output/'status.json', dict(state='complete', completed=completed))
    except BaseException as error:
        base.write_json(output/'status.json', dict(state='failed', error=f'{type(error).__name__}: {error}', completed=completed))
        raise


if __name__ == '__main__':
    main()
