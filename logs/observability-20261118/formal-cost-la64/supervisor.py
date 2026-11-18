#!/usr/bin/env python3
"""One serial control/observe pair using the same frozen official inputs."""
import importlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

ROOT = Path('/home/wzy/Venuos')
BATCH = Path(__file__).resolve().parent
PREPARED = BATCH.parent / 'prepared-final-la64'
sys.path.insert(0, str(ROOT / 'venuos/scripts'))
profile = importlib.import_module('buildstorm-profile')
base = profile.base


def status(state, **fields):
    base.write_json(BATCH / 'status.json', dict(
        state=state, pid=os.getpid(), updated=time.strftime('%Y-%m-%dT%H:%M:%S%z'),
        source_commit='365a4e37c10327dc4717764aa4b404ac0676d570', **fields))


def interrupted(signum, _frame):
    raise KeyboardInterrupt(f'signal {signum}')


signal.signal(signal.SIGTERM, interrupted)
signal.signal(signal.SIGINT, interrupted)
try:
    results = {}
    for mode in ('control', 'observe'):
        status('running', mode=mode, completed=list(results))
        print(f'{time.ctime()} starting {mode}', flush=True)
        results[mode] = profile.run(BATCH / mode, PREPARED, 'la64', mode, 19)
        base.write_json(BATCH / 'completed-rounds.json', results)
    status('analyzing', completed=list(results))
    with (BATCH / 'analyzer.log').open('w') as log:
        subprocess.run([
            sys.executable, str(ROOT / 'venuos/scripts/analyze-observations.py'),
            str(BATCH / 'observe/la64-1/console.log'),
            '--output', str(BATCH / 'analysis'), '--arch', 'loongarch64',
            '--kernel-elf', str(PREPARED / 'assets/la64/starryos'),
            '--image', str(PREPARED / 'rootfs.img'),
        ], cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
    analysis = json.loads((BATCH / 'analysis/report.json').read_text())
    if analysis['phase'] != 'compile':
        raise RuntimeError('observation window is not the compile phase')
    placements = {
        mode: json.loads((BATCH / mode / 'la64-1/affinity.json').read_text())
        for mode in results
    }
    placement_keys = ('node', 'vcpu_cpus', 'emulator_cpus', 'reserved_cpus')
    same_placement = all(placements['control'][key] == placements['observe'][key]
                         for key in placement_keys)
    comparison = dict(
        control_official_elapsed_s=results['control']['elapsed_s'],
        observe_official_elapsed_s=results['observe']['elapsed_s'],
        observed_native_window_s=analysis['window_ns'] / 1e9,
        official_elapsed_ratio=results['observe']['elapsed_s'] / results['control']['elapsed_s'],
        same_cpu_placement=same_placement,
        cpu_placements={mode: {key: place[key] for key in placement_keys}
                        for mode, place in placements.items()},
        note=('One serial pair, not three-run medians. Official observed elapsed includes '
              'probe startup/export; native window excludes them but has different '
              'boundaries. Report separate durations; do not infer pure instrumentation '
              'overhead from mismatched boundaries. NUMA memory binding is not enforced.'),
        source_manifest=str(PREPARED / 'manifest.json'))
    base.write_json(BATCH / 'comparison.json', comparison)
    if not same_placement:
        raise RuntimeError('CPU placement differs; timings are not an equivalent pair')
    status('complete', comparison=comparison)
    print(json.dumps(comparison), flush=True)
except BaseException as error:
    status('failed', error=f'{type(error).__name__}: {error}')
    raise
