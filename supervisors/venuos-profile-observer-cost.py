from pathlib import Path
import json, os, subprocess, time

root = Path('/home/wzy/Venuos')
out = root / 'venuos/logs/observer-cost-20261118'
out.mkdir()
(out / 'supervisor.pid').write_text(str(os.getpid()) + '\n')

def state(**fields):
    fields['updated_at'] = time.strftime('%Y-%m-%dT%H:%M:%S%z')
    (out / 'status.json').write_text(json.dumps(fields, indent=2) + '\n')

def run(stage, command):
    state(state='running', stage=stage)
    with (out / f'{stage}.log').open('w') as log:
        result = subprocess.run(command, cwd=root, stdout=log, stderr=subprocess.STDOUT)
    return result.returncode

try:
    if run('prepare', ['python3', 'venuos/scripts/buildstorm-profile.py', 'prepare',
                      '--arch', 'la64', '--node', '1', '--output', str(out / 'prepared')]):
        raise RuntimeError('final probe preparation failed')
    state(state='waiting', stage='prior-runtime-validation')
    prior = root / 'venuos/logs/runtime-repair-20261118/runtime-validation-status.json'
    while True:
        status = json.loads(prior.read_text())
        if status['state'] == 'complete':
            break
        if status['state'] == 'failed':
            raise RuntimeError('runtime validation failed; cost measurements not started')
        time.sleep(2)
    code = run('qperf-cost', ['python3', 'venuos/scripts/qperf-cost.py', '--arch', 'la64',
                            '--prepared', str(out / 'prepared'), '--output', str(out / 'qperf-cost')])
    results = {'qperf_cost_exit': code}
    for mode in ('control', 'latency'):
        code = run(mode, ['python3', 'venuos/scripts/buildstorm-profile.py', 'run',
                         '--arch', 'la64', '--node', '1', '--mode', mode,
                         '--prepared', str(out / 'prepared'), '--output', str(out / mode)])
        results[f'{mode}_exit'] = code
        (out / 'stage-results.json').write_text(json.dumps(results, indent=2) + '\n')
        if code:
            raise RuntimeError(f'{mode} did not pass; preserved all failed output')
    state(state='complete' if not results['qperf_cost_exit'] else 'partial', results=results)
except BaseException as error:
    state(state='failed', error=str(error))
    raise
