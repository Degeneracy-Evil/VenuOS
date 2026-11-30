#!/usr/bin/env python3
"""Serial Linux/Venuos host-CPU samples over the official compile envelope."""
import copy
import importlib.util
import json
from pathlib import Path
import signal
import subprocess
import sys
import threading
import time

ROOT = Path('/home/wzy/Venuos')
OUT = Path(__file__).resolve().parent
PERF = Path.home()/'opt/perf-tools/bin/perf'
sys.path.insert(0, str(ROOT/'venuos/scripts'))
source = ROOT/'venuos/logs/linux-comparison-rv12-20261127/run.py'
spec = importlib.util.spec_from_file_location('reference_runner', source)
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)
runner.OUT = OUT
plan = copy.deepcopy(json.loads((source.parent/'plan.json').read_text()))
candidate = ROOT/'venuos/logs/timer-sstc-20261127/candidate'
plan['inputs']['rv64']['venuos'] = dict(directory=str(candidate), manifest=json.loads((candidate/'manifest.json').read_text()))
original_run = runner.base.run_round


def measured_run(output, manifest, arch, number, timeout, **kwargs):
    manifest.update(measurement='host-perf-task-clock', instrumented=True)
    stop = threading.Event()
    errors = []
    def monitor():
        process = None
        evidence = dict(event='task-clock:u', frequency=99, call_graph='fp', scope='serial compile envelope, all QEMU threads', started=False)
        try:
            console = output/f'{arch}-{number}/console.log'
            while not stop.wait(0.05):
                text = console.read_text(errors='replace') if console.exists() else ''
                if 'BUILDSTORM_BEGIN mode=multi\n' in text:
                    status = json.loads((output/'status.json').read_text())
                    pid = status['qemu_pid']
                    command = [str(PERF), 'record', '-e', 'task-clock:u', '-F', '99', '-g', '-o', str(output/'host-perf.data'), '-p', str(pid)]
                    evidence.update(command=command, pid=pid, started=True, begin_monotonic=time.monotonic())
                    with (output/'perf.stderr').open('w') as log:
                        process = subprocess.Popen(command, stdout=log, stderr=log)
                        while not stop.wait(0.05):
                            if process.poll() is not None:
                                raise RuntimeError('perf exited during compile')
                            text = console.read_text(errors='replace')
                            if 'BUILDSTORM_COMPILE mode=multi' in text:
                                break
                        process.send_signal(signal.SIGINT)
                        evidence.update(end_monotonic=time.monotonic(), returncode=process.wait(timeout=15))
                    if evidence['returncode'] not in (0, -signal.SIGINT):
                        raise RuntimeError('perf recording failed')
                    break
            if not evidence['started']:
                raise RuntimeError('compile start not observed')
        except BaseException as exc:
            errors.append(repr(exc))
        finally:
            if process is not None and process.poll() is None:
                process.kill()
                process.wait()
            evidence['errors'] = errors
            runner.base.write_json(output/'perf-window.json', evidence)
    thread = threading.Thread(target=monitor)
    thread.start()
    try:
        result = original_run(output, manifest, arch, number, timeout, **kwargs)
    finally:
        stop.set()
        thread.join()
    if errors:
        raise RuntimeError(errors)
    assert result['ok']
    with (output/'host-perf-report.txt').open('w') as report:
        subprocess.run([str(PERF), 'report', '--stdio', '--no-children', '--show-nr-samples', '--percent-limit', '0.1', '-i', str(output/'host-perf.data')], stdout=report, check=True)
    return result

runner.base.run_round = measured_run
runner.base.write_json(OUT/'plan.json', plan)
rows = [json.loads((OUT/'recovered-linux.json').read_text())]
try:
    for number, variant in [(2, 'venuos')]:
        print('starting', variant, flush=True)
        row = runner.run_one(plan, dict(arch='rv64', variant=variant, round=number))
        rows.append(row)
        runner.base.write_json(OUT/'completed.json', rows)
        print('finished', variant, json.dumps(row['result']), flush=True)
    runner.base.write_json(OUT/'status.json', dict(state='complete', runs=len(rows)))
except BaseException as exc:
    runner.base.write_json(OUT/'status.json', dict(state='failed', error=repr(exc)))
    raise
