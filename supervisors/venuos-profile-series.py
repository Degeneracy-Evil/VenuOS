from pathlib import Path
import concurrent.futures
import json
import subprocess
import sys
import time

root = Path('/home/wzy/Venuos')
out = Path(sys.argv[1])
modes = ['smoke', 'control', 'count', 'qperf', 'latency']

def save(state):
    temporary = out / 'status.tmp'
    temporary.write_text(json.dumps(state, indent=2) + '\n')
    temporary.replace(out / 'status.json')

def run(mode, arch, node):
    directory = out / mode / arch
    command = ['python3', 'venuos/scripts/buildstorm-profile.py', 'run',
               '--arch', arch, '--node', str(node), '--prepared', str(out / 'prepared' / arch),
               '--mode', mode, '--output', str(directory)]
    with (out / f'{mode}-{arch}.log').open('w') as log:
        process = subprocess.Popen(command, cwd=root, stdin=subprocess.DEVNULL,
                                   stdout=log, stderr=subprocess.STDOUT)
        (out / f'{mode}-{arch}.pid').write_text(str(process.pid) + '\n')
        code = process.wait()
    if code:
        raise RuntimeError(f'{mode}/{arch} exited {code}; inspect its log/status')
    return json.loads((directory / 'result.json').read_text())

results = {}
try:
    for mode in modes:
        save({'state': 'running', 'mode': mode, 'completed': results})
        with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
            jobs = {pool.submit(run, mode, arch, node): arch for arch, node in [('rv64', 0), ('la64', 1)]}
            current = {}
            for job in concurrent.futures.as_completed(jobs):
                current[jobs[job]] = job.result()
                save({'state': 'running', 'mode': mode, 'completed': results, 'current': current})
        results[mode] = current
    subprocess.run(['python3', 'venuos/scripts/summarize-buildstorm-profile.py', str(out)], cwd=root, check=True)
    save({'state': 'complete', 'completed': results, 'analysis': str(out / 'analysis.json')})
except BaseException as error:
    save({'state': 'failed', 'error': str(error), 'completed': results})
    raise
