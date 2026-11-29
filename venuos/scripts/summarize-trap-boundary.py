#!/usr/bin/env python3
"""Archive full trap-boundary runs and compare inclusive and nonrecursive costs."""
import argparse
import csv
import gzip
import hashlib
import importlib
import json
from pathlib import Path
import shutil

probe = importlib.import_module('prepare-trap-boundary')
base, ROOT = probe.base, probe.ROOT


def host_cpu(run, phases):
    rows = list(csv.DictReader((run/'host.tsv').open(), delimiter='\t'))
    total = 0.0
    for previous, current in zip(rows, rows[1:]):
        low = max(phases['compile_begin_s'], float(previous['elapsed_s']))
        high = min(phases['compile_end_s'], float(current['elapsed_s']))
        if high > low:
            total += (high-low)*float(current['cpu_percent'])/100
    return total


def function_totals(paths):
    result = {}
    fields = ('entries', 'completed', 'censored', 'cpu_ns', 'completed_cpu_ns',
              'self_cpu_ns', 'span_wall_ns', 'irq_dispatch_ns', 'irq_return_ns',
              'switches', 'plans')
    for fn, name in enumerate(probe.NAMES):
        selected = [p for p in paths if p['path_ids'][-1] == fn]
        outer = [p for p in selected if fn not in p['path_ids'][:-1]]
        row = {key: sum(p[key] for p in outer) for key in fields}
        row.update(all_physical_entries=sum(p['entries'] for p in selected),
                   recursion_policy='Exclude same-function ancestors for CPU union and means.')
        row['mean_completed_cpu_us'] = row['completed_cpu_ns']/row['completed']/1000 if row['completed'] else None
        row['mean_completed_wall_us'] = row['span_wall_ns']/row['completed']/1000 if row['completed'] else None
        result[name] = row
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--logs', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    logs, output = args.logs.resolve(), args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    result = {}
    for arch in ('rv64', 'la64'):
        directory = logs/f'full-{arch}'
        saved = json.loads((directory/'summary.json').read_text())
        raw_bytes = (directory/'boundaries-raw.json').read_bytes()
        raw = json.loads(raw_bytes)
        checked = probe.aggregate(raw)
        for key, value in checked.items():
            assert json.loads(json.dumps(value)) == saved[key], key
        assert saved['result']['ok'] and saved['result']['script_exit'] == 0
        assert hashlib.sha256(raw_bytes).hexdigest() == saved['raw_sha256']
        manifest = json.loads((directory/'manifest.json').read_text())
        for field, file in [('plugin_source_sha256', 'venuos/probes/trap-boundary/plugin.c'),
                            ('driver_sha256', 'venuos/scripts/profile-trap-boundary.py'),
                            ('preparer_sha256', 'venuos/scripts/prepare-trap-boundary.py')]:
            assert base.sha256(ROOT/file) == manifest[field], field
        cache = json.loads((directory/'cache-precondition.json').read_text())
        assert cache['history_bytes'][-2:] == [0, 0] and cache['remaining_bytes'] == 0
        target = output/arch
        target.mkdir()
        for name in ('summary.json', 'manifest.json', 'boundaries.json', 'sites.tsv', 'cache-precondition.json', 'entry.asm'):
            shutil.copy2(directory/name, target/name)
        (target/'entry.asm').write_text('\n'.join(line.rstrip()
            for line in (directory/'entry.asm').read_text().splitlines())+'\n')
        (target/'boundaries-raw.json.gz').write_bytes(gzip.compress(raw_bytes, mtime=0))
        assert gzip.decompress((target/'boundaries-raw.json.gz').read_bytes()) == raw_bytes
        run = directory/f'{arch}-1'
        for name in ('result.json', 'affinity.json', 'guest-command.txt', 'host.tsv'):
            shutil.copy2(run/name, target/name)
        (target/'judge.txt').write_text('\n'.join(line.rstrip()
            for line in (run/'judge.txt').read_text().splitlines())+'\n')
        console = (run/'console.log').read_text(errors='replace')
        faults = []
        for marker in ('VENUOS_VMSTAT_BEFORE', 'VENUOS_VMSTAT_AFTER'):
            assert console.count(marker) == 1
            faults.append(int(console.split(marker)[1].split('pgfault ', 1)[1].splitlines()[0]))
        assert faults[1] >= faults[0]
        summary = dict(checked)
        summary['functions'] = function_totals(checked['paths'])
        summary['pgfault_delta'] = faults[1]-faults[0]
        summary['diagnostic_elapsed_s'] = saved['result']['elapsed_s']
        match, = list(base.COMPILE.finditer(console))
        summary['artifact_bytes'] = int(match[3])
        summary['cores'] = int(match[2])
        summary['qemu_process_cpu_s_estimate'] = host_cpu(run, saved['result']['phases'])
        summary['observed_vcpu_cpu_plus_probe_s'] = sum(
            checked[key] for key in ('kernel_cpu_s', 'user_cpu_s', 'probe_cpu_s'))
        summary['root_scoped_cpu_s'] = sum(p['cpu_ns'] for p in checked['paths'] if len(p['path_ids']) == 1)/1e9
        summary['outside_scopes_cpu_s'] = checked['kernel_cpu_s']-summary['root_scoped_cpu_s']
        # User-entry prefix includes its user-restore suffix. Other short
        # intervals may overlap enclosing Rust scopes through nested traps.
        boundary_keys = ('save_kernel', 'save_user', 'restore_kernel',
                         'enter_user_including_restore', 'raw_context_switch',
                         'return_transition_kernel', 'return_transition_user')
        summary['boundary_cpu_sum_s'] = sum(checked['shorts'][key]['cpu_ns'] for key in boundary_keys)/1e9
        summary['remaining_lower_estimate_s'] = summary['outside_scopes_cpu_s']-summary['boundary_cpu_sum_s']
        summary['stop_tail_wall_upper_s'] = sum(max(0, c['end_wall_ns']-raw['stop_wall_ns'])/1e9
            for c in raw['cpus'] if c['ended'])
        summary['kernel_sha256'] = manifest['assets'][arch]['kernel_sha256']['starryos']
        summary['raw_sha256'] = saved['raw_sha256']
        result[arch] = summary
        with (target/'paths.tsv').open('w') as stream:
            fields = ['path', 'entries', 'completed', 'censored', 'cpu_s', 'self_cpu_s',
                      'mean_completed_cpu_us', 'mean_completed_wall_us', 'irq_dispatch_s', 'irq_return_s', 'switches']
            writer = csv.DictWriter(stream, fieldnames=fields, delimiter='\t', lineterminator='\n')
            writer.writeheader()
            for p in checked['paths']:
                writer.writerow(dict(path=' -> '.join(p['path']), entries=p['entries'],
                    completed=p['completed'], censored=p['censored'], cpu_s=p['cpu_ns']/1e9,
                    self_cpu_s=p['self_cpu_ns']/1e9,
                    mean_completed_cpu_us=p['mean_completed_cpu_us'],
                    mean_completed_wall_us=p['mean_completed_wall_us'],
                    irq_dispatch_s=p['irq_dispatch_ns']/1e9,
                    irq_return_s=p['irq_return_ns']/1e9, switches=p['switches']))
    result['source_sha256'] = {str(p.relative_to(ROOT)): base.sha256(p) for p in (
        ROOT/'venuos/probes/trap-boundary/plugin.c',
        ROOT/'venuos/probes/trap-boundary/calibration.S',
        ROOT/'venuos/scripts/prepare-trap-boundary.py',
        ROOT/'venuos/scripts/profile-trap-boundary.py',
        ROOT/'venuos/scripts/check-trap-boundary.py', Path(__file__).resolve())}
    result['limits'] = [
        'One instrumented full compile per architecture; no optimization or native hardware latency claim.',
        'Kernel CPU denotes vCPU execution between observed ordinary trap vectors and user-return TBs; fast TLB refill and firmware before vectors are not separate scopes.',
        'Return transition includes SRET/ERTN, helpers and lookup or translation before the first resumed TB.',
        'Global CPU also contains residual TCG instrumentation costs; C callback body cost is subtracted.',
        'Open scopes are censored at the marked window tail; their attributed CPU remains included, completed-call means exclude them.',
        'Inclusive paths overlap; nonrecursive function totals remove same-function recursion only.',
        'Ordinary handler path with no kernel-trap ancestor is normally user-origin; window-start truncation can also remove an ancestor.',
        'The plans counter observes emitted execute_switch_plan entries only; inlined calls are not counted.',
        'Raw context-switch assembly excludes FP state preparation, address-space work and runtime switch tails.',
        'Context keys are trusted kernel TP addresses and may be reused after a lifetime ends; they are not thread counts.',
        'Probe perturbation is material; interval totals are diagnostic, and Linux was not measured with these same boundaries.',
        'The boundary CPU sum can overlap enclosing Rust scopes; subtracting it yields a conservative residual estimate, subject to observation-boundary error.']
    base.write_json(output/'summary.json', result)
    shutil.copy2(logs/'experiment.json', output/'experiment.json')
    shutil.copy2(logs/'source-review.json', output/'source-review.json')
    shutil.copy2(logs/'symbol-audit.json', output/'symbol-audit.json')
    for name in ('calibration-v3', 'calibration-tail-v3'):
        shutil.copy2(logs/name/'checked.json', output/f'{name}.json')
    for arch in ('rv64', 'la64'):
        shutil.copy2(logs/f'smoke-{arch}-v4/summary.json', output/f'smoke-{arch}.json')
    print(json.dumps({arch: {key: value for key, value in result[arch].items()
        if key not in ('paths', 'shorts', 'functions')} for arch in ('rv64', 'la64')}))


if __name__ == '__main__':
    main()
