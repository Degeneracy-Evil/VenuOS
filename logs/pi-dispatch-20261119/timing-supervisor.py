from datetime import datetime
import json
from pathlib import Path
import subprocess
import time

root = Path('/home/wzy/Venuos')
results = Path(__file__).resolve().parent
build_tree = Path('/home/wzy/venuos-pin-ab-control-20261119')
control_commit = 'b11195a6ced65a1c6eb28f0f3efd14b6d7b04b0a'
candidate_commit = '55bedc8104c5e6af8adf71b59b33157417bf718b'
control = results / 'prepared-control-timing'
candidate = results / 'prepared-candidate-timing'
formal = results / 'diagnostic-official'
timing = results / 'timing'
script = 'venuos/scripts/buildstorm-ab.py'


def write_status(state, **fields):
    path = results / 'supervisor-status.json'
    update = path.with_suffix('.tmp')
    update.write_text(json.dumps(dict(state=state, updated=datetime.now().astimezone().isoformat(), **fields), indent=2) + '\n')
    update.replace(path)


def read_status(directory):
    path = directory / 'status.json'
    return json.loads(path.read_text()) if path.exists() else {}


def await_status(directory, accepted, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        state = read_status(directory)
        if state.get('state') in accepted:
            return state
        if state.get('state') == 'failed':
            raise RuntimeError(f'{directory}: {state}')
        time.sleep(3)
    raise RuntimeError(f'timed out waiting for {directory.name}: {accepted}')


def build_candidate():
    assert subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=build_tree, text=True).strip() == control_commit
    assert not subprocess.check_output(['git', 'status', '--porcelain'], cwd=build_tree).strip()
    subprocess.run(['git', 'switch', '--detach', candidate_commit], cwd=build_tree, check=True)
    args = ['taskset', '-c', '16-31', 'python3', script, '--arch', 'la64',
            '--control', str(control), '--prepare-config', 'venuos/configs/build-loongarch64-qemu.toml',
            '--output', str(candidate)]
    subprocess.run(args, cwd=build_tree, check=True)


try:
    write_status('waiting-for-control-build')
    await_status(control, {'prepared'}, 1800)
    write_status('building-timing-candidate')
    build_candidate()
    path = 'build_config'
    left = json.loads((control / 'manifest.json').read_text())
    right = json.loads((candidate / 'manifest.json').read_text())
    assert [left['commit'], right['commit']] == [control_commit, candidate_commit]
    assert left[path]['sha256'] == right[path]['sha256']
    write_status('waiting-for-diagnostic-guest')
    diagnostic = await_status(formal, {'complete', 'failed'}, 5400)
    for number in (1, 2):
        await_status(results / f'candidate-smoke-{number}', {'complete'}, 1)
    write_status('running-timing', diagnostic_state=diagnostic['state'], timing=str(timing))
    subprocess.run(['python3', script, '--arch', 'la64', '--control', str(control), '--candidate',
                    str(candidate), '--rounds', '3', '--output', str(timing)], cwd=root, check=True)
    write_status('complete', timing=str(timing))
except BaseException as error:
    write_status('failed', error=f'{type(error).__name__}: {error}')
    raise
