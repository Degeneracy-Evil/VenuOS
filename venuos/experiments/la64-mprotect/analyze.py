#!/usr/bin/env python3
"""Audit the LA64-only matrix and compare all 34 CPU/MM operations."""
import argparse
import json
from pathlib import Path
import statistics
import tomllib


def read(path):
    return json.loads(path.read_text())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    out = args.output.resolve()
    root = Path(__file__).resolve().parents[3]
    control = tomllib.loads((root / 'venuos/configs/build-loongarch64-qemu-heap-prefault.toml').read_text())
    candidate = tomllib.loads((root / 'venuos/configs/build-loongarch64-qemu-mprotect-unchanged.toml').read_text())
    candidate['features'].remove('starry-kernel/venuos-mprotect-unchanged')
    assert control == candidate
    plan = read(out / 'matrix.json')
    assert plan['state'] == 'complete' and len(plan['completed']) == 9
    checks = {}
    data = {}
    order = None
    launches = []
    for item in plan['completed']:
        run = Path(item['directory'])
        variant = item['variant']
        result = read(run / 'results.json')
        assert result['passed'] and result['arch'] == 'la64'
        assert result['scale'] == 4 and result['policy'] == 'default' and result['group'] == 'all'
        assert len(result['rows']) == 34
        cases = [r['case'] for r in result['rows']]
        if order is None:
            order = cases
        assert cases == order
        prepared = read(run.parent / 'prepared.json')
        system = 'linux' if variant == 'linux' else 'venuos'
        asset = prepared['inputs']['la64'][system]['manifest']['assets']['la64']
        launch = read(run / 'qemu-actual.json')
        assert launch['qemu_sha256'] == '7c5de24013ee5c62357fb316648a33020e2df3bcfc4cea1622c6d9da4826ffc4'
        argv = launch['args']
        for flag, value in [('-m', '8G'), ('-smp', '12'), ('-cpu', 'la464')]:
            assert argv[argv.index(flag) + 1] == value
        assert not set(argv).intersection(['-plugin', '-gdb', '-icount'])
        assert any('snapshot=on' in x and prepared['images']['la64']['path'] in x for x in argv)
        if system == 'venuos':
            assert launch['efi_sha256'] == asset['kernel_sha256']['starryos.bin']
            assert launch['firmware_sha256'] == asset['kernel_sha256']['code.fd']
            assert launch['vars_before_sha256'] == asset['kernel_sha256']['vars-template.fd']
        else:
            assert launch['kernel_sha256'] == asset['kernel_sha256']['linux.kernel']
        affinity = read(run / 'affinity.json')
        assert affinity['vcpu_cpus'] == list(range(90, 114, 2)) and affinity['emulator_cpus'] == [114, 116]
        assert read(run / 'cache-precondition.json')['remaining_bytes'] == 0
        assert read(run / 'process.json')['returncode'] == 0
        for row in result['rows']:
            expected = (row['operations'], row['bytes'])
            assert checks.setdefault(row['case'], expected) == expected
            if row['case'] not in ['getpid', 'protect_remote_2m']:
                assert checks.setdefault((item['sample'], row['case']), row['check']) == row['check']
            data.setdefault((variant, row['case']), []).append(row['ns'] / 1e6)
        launches.append(dict(variant=variant, sample=item['sample'], run=str(run)))
    rows = []
    for case in order:
        values = {}
        for variant in ['control', 'candidate', 'linux']:
            samples = data[variant, case]
            assert len(samples) == 3
            values[variant] = dict(samples_ms=samples, median_ms=statistics.median(samples), range_ms=[min(samples), max(samples)])
        baseline, optimized, linux = [values[v]['median_ms'] for v in ['control', 'candidate', 'linux']]
        rows.append(dict(case=case, systems=values, saved_percent=100 * (1 - optimized / baseline),
                         control_over_linux=baseline / linux, candidate_over_linux=optimized / linux))
    summary = dict(passed=True, launches=launches, measurements=306, rows=rows,
                   config_only_difference='starry-kernel/venuos-mprotect-unchanged',
                   scope='Three serial interleaved samples per condition. Same frozen program and repaired QEMU. Operation-specific gains are not BuildStorm gains.')
    (out / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
    print(json.dumps(summary, indent=2))


if __name__ == '__main__':
    main()
