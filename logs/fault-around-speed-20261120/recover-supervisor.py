#!/usr/bin/env python3
"""Continue valid running lanes and retry only rounds rejected before QEMU startup."""
import importlib.util
import json
from pathlib import Path
import subprocess
import time

OUT=Path(__file__).resolve().parent
spec=importlib.util.spec_from_file_location('speed',OUT/'run-speed.py')
speed=importlib.util.module_from_spec(spec);spec.loader.exec_module(speed)
m=speed.matrix
active={}
retries={}
try:
    while True:
        states={name:m.read(OUT/f'{name}-status.json') for name in ('la64-pair-1','la64-pair-2','la64-pair-3')}
        if all(state['state']=='complete' for state in states.values()):
            break
        for name,state in states.items():
            if name in active:
                code=active[name].poll()
                if code is not None:
                    if code:
                        raise RuntimeError(f'{name} retry failed with {code}')
                    del active[name]
                continue
            if state['state']=='failed':
                if 'cache advice' not in state.get('error','') or name in retries:
                    raise RuntimeError(state)
                lane=m.read(OUT/name/'plan.json')
                with (OUT/f'{name}-retry.stdout').open('w') as log:
                    child=subprocess.Popen(['taskset','--cpu-list',','.join(map(str,lane['cpus'])),
                        'python3',str(OUT/'run-speed.py'),name,'resume'],cwd=speed.ROOT,
                        stdin=subprocess.DEVNULL,stdout=log,stderr=subprocess.STDOUT)
                active[name]=child;retries[name]=child.pid
        m.base.write_json(OUT/'recovery-progress.json',dict(states=states,retries=retries,
            retry_pids={name:child.pid for name,child in active.items()}))
        time.sleep(5)
    for child in active.values():
        if child.wait()!=0:
            raise RuntimeError('cache retry failed')
    m.summarize('la64')
    m.state('experiment','complete',cache_precondition_retries=retries)
except BaseException as error:
    m.state('experiment','failed',error=repr(error))
    raise
