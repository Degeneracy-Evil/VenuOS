#!/usr/bin/env python3
"""Run the collector smoke and phase-triggered observation on disjoint QEMU pools."""
import json
from pathlib import Path
import subprocess
import time

ROOT = Path('/home/wzy/Venuos')
OUT = ROOT / 'venuos/logs/fault-around-20261120'
PREPARED = OUT / 'prepared-la64'


def status(state, **values):
    path = OUT / 'experiment-status.json'
    temporary = path.with_suffix('.tmp')
    temporary.write_text(json.dumps(dict(state=state, updated=time.strftime('%FT%T%z'), **values), indent=2) + '\n')
    temporary.replace(path)


try:
    status('waiting-for-prepared-kernel')
    while True:
        source = json.loads((PREPARED / 'status.json').read_text())
        if source['state'] == 'prepared':
            break
        if source['state'] == 'failed':
            raise RuntimeError(source)
        time.sleep(5)
    jobs = []
    for name, extra in [('smoke', ['--smoke', '--start', '0', '--seconds', '12']),
                        ('la64-rdif-pcie', ['--trigger-crate', 'rdif-pcie', '--seconds', '30'])]:
        command = ['python3', 'venuos/scripts/buildstorm-fault-metrics.py', '--arch', 'la64',
                   '--prepared', str(PREPARED), '--output', str(OUT / name),
                   '--device', '64512', '--inode', '51658', *extra]
        with (OUT / (name + '.stdout')).open('w') as log:
            child = subprocess.Popen(command, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT)
        jobs.append(dict(name=name, pid=child.pid, process=child))
    while any(job['process'].poll() is None for job in jobs):
        status('running', jobs=[dict(name=j['name'], pid=j['pid'], exit_code=j['process'].poll()) for j in jobs])
        time.sleep(5)
    summary = [dict(name=j['name'], pid=j['pid'], exit_code=j['process'].returncode) for j in jobs]
    status('complete' if all(j['exit_code'] == 0 for j in summary) else 'failed', jobs=summary)
except BaseException as error:
    status('failed', error=str(error))
    raise
