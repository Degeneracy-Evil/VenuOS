"""Continue independent latency collection if the qperf series fails."""
from pathlib import Path
import json
import os
import subprocess
import sys
import time

root = Path('/home/wzy/Venuos')
out = Path(sys.argv[1])

def save(value):
    temporary = out / 'latency-fallback-status.tmp'
    temporary.write_text(json.dumps(value, indent=2) + '\n')
    temporary.replace(out / 'latency-fallback-status.json')

save({'state': 'waiting', 'condition': 'series failed in qperf; never duplicate an existing latency run'})
while True:
    status = json.loads((out / 'status.json').read_text())
    if status.get('mode') == 'latency' or status['state'] == 'complete':
        save({'state': 'not_needed', 'reason': 'normal series advanced'})
        break
    if status['state'] == 'failed':
        if not status.get('error', '').startswith('qperf/'):
            save({'state': 'not_started', 'reason': 'failure outside qperf', 'series': status})
            break
        if any((out / 'latency' / arch).exists() for arch in ('rv64', 'la64')):
            save({'state': 'not_started', 'reason': 'latency output exists; preserve it'})
            break
        (out / 'qperf-series-failure.json').write_text(json.dumps(status, indent=2) + '\n')
        jobs = []
        for arch, node in [('rv64', 0), ('la64', 1)]:
            command = ['python3', 'venuos/scripts/buildstorm-profile.py', 'run',
                       '--arch', arch, '--node', str(node), '--prepared', str(out / 'prepared' / arch),
                       '--mode', 'latency', '--output', str(out / 'latency' / arch)]
            log = (out / f'latency-{arch}.log').open('w')
            process = subprocess.Popen(command, cwd=root, stdin=subprocess.DEVNULL,
                                       stdout=log, stderr=subprocess.STDOUT)
            jobs.append((arch, process, log))
            (out / f'latency-{arch}.pid').write_text(str(process.pid) + '\n')
        save({'state': 'running', 'pids': {arch: p.pid for arch, p, _ in jobs},
              'qperf_failure': status['error']})
        codes = {}
        for arch, process, log in jobs:
            codes[arch] = process.wait()
            log.close()
        save({'state': 'complete' if all(c == 0 for c in codes.values()) else 'failed',
              'exit_codes': codes, 'qperf_still_failed': True,
              'note': 'Latency collection is independent; overall series remains incomplete.'})
        break
    time.sleep(15)
