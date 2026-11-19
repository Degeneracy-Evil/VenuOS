import importlib
import json
from pathlib import Path
import sys
import time

output=Path(__file__).resolve().parent
root=output.parents[2]
sys.path.insert(0,str(root/'venuos/scripts'))
runner=importlib.import_module('buildstorm-fault-metrics')
archs=('la64','rv64')


def read(path):
    return json.loads(path.read_text())


def summarize(arch,phase):
    current=output/f'{arch}-{phase}'
    old=root/'venuos/logs/pi-selection-20261119'/f'{arch}-rdif-pcie'
    status=read(current/'status.json')
    assert status['state']=='complete',status
    result=read(current/f'{arch}-1'/'result.json')
    assert status['result']==result and result['ok'] and result['script_exit']==0
    manifest=read(current/'manifest.json')
    window=manifest['fault_window']
    prior=read(old/'manifest.json')
    assets=manifest['assets'][arch]
    assert all(assets[k]==prior['assets'][arch][k] for k in ('qemu_sha256','image_sha256','smp','memory'))
    assert manifest['pi_target']==prior['pi_target']
    affinity=read(current/f'{arch}-1'/'affinity.json')
    assert all(affinity[k]==read(old/f'{arch}-1'/'affinity.json')[k] for k in ('node','vcpu_cpus','emulator_cpus','reserved_cpus'))
    raw=(current/f'{arch}-1'/'console.log').read_text(errors='replace')
    report=runner.recover(raw,window.get('start_seconds',0),window['duration_seconds'],trigger_crate=window.get('trigger_crate'))
    runner.resolve_image_paths(report, assets['image'])
    assert report==read(current/'fault-metrics.json')
    s=report['stages']
    parent=s['pi_runnable_to_selected']['total_ns']
    other=s['pi_selection_other_cpu']['total_ns']
    names=('pi_slow_paired','pi_handoff_to_claim','pi_runnable_to_selected','pi_selection_split','pi_selection_unsplit',*runner.PI_SELECTION_REASONS,'pi_other_cpu_balance_split','pi_other_cpu_balance_unsplit',*runner.PI_BALANCE_STAGES)
    return dict(compilation_seconds=result['elapsed_s'],window_start_seconds=report['offset_s'],window_duration_seconds=window['duration_seconds'],target=report['pi_target'],
                prior_time_before_selected_ns=read(old/'fault-metrics.json')['stages']['pi_runnable_to_selected']['total_ns'],
                other_cpu_share_of_parent=other/parent if parent else None,
                balance_coverage_of_other_cpu=s['pi_other_cpu_balance_split']['total_ns']/other if other else None,
                stages={name:s[name] for name in names})


def wait_for_official():
    deadline=time.monotonic()+5400
    while time.monotonic()<deadline:
        states=[read(output/f'{arch}-supervisor-status.json') for arch in archs]
        if any(s['state']=='failed' for s in states):
            raise RuntimeError(states)
        if all(s['state']=='complete' for s in states):
            return
        time.sleep(5)
    raise RuntimeError('formal profiling completion timed out')


if sys.argv[1:]==['--wait']:
    wait_for_official()
    phase='rdif-pcie'
else:
    assert sys.argv[1:]==['--smoke']
    phase='smoke'
summary={arch:summarize(arch,phase) for arch in archs}
runner.base.write_json(output/f'{phase}-summary.json',summary)
for arch,result in summary.items():
    print(arch,result['other_cpu_share_of_parent'],result['balance_coverage_of_other_cpu'],flush=True)
