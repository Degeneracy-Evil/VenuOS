#!/usr/bin/env python3
"""Validate diagnostic coverage and report times separately from leaf counts."""
import argparse
import json
from pathlib import Path
import tomllib


def read(path):
    return json.loads(path.read_text())


def audit_run(directory, prepared):
    expected_qemu = dict(rv64='fd06fc48621ee070a0ab32425c636616a3da7e5e2c875012f3b02ab57a694704',
                         la64='7c5de24013ee5c62357fb316648a33020e2df3bcfc4cea1622c6d9da4826ffc4')
    directory = Path(directory)
    result = read(directory / 'results.json')
    assert result['passed'] and all(row['ns'] > 0 for row in result['rows'])
    arch, case = result['arch'], result['case']
    launch = read(directory / 'qemu-actual.json')
    assert launch['qemu_sha256'] == expected_qemu[arch]
    argv = launch['args']
    for flag, value in [('-smp', '12'), ('-m', '8G'), ('-cpu', 'rv64,svvptc=on' if arch == 'rv64' else 'la464')]:
        assert argv[argv.index(flag) + 1] == value
    assert not set(argv) & {'-gdb', '-plugin', '-icount'}
    assert any('snapshot=on' in arg and prepared['images'][arch]['path'] in arg for arg in argv)
    asset = prepared['inputs'][arch]['venuos']['manifest']['assets'][arch]
    assert launch['kernel_sha256' if arch == 'rv64' else 'efi_sha256'] == asset['kernel_sha256']['starryos.bin']
    if arch == 'rv64':
        assert launch['initrd_sha256'] == asset['kernel_sha256']['starryos.initramfs.cpio']
    else:
        assert launch['firmware_sha256'] == asset['kernel_sha256']['code.fd']
        assert launch['vars_before_sha256'] == asset['kernel_sha256']['vars-template.fd']
    affinity = read(directory / 'affinity.json')
    assert [v['host_cpu'] for v in affinity['vcpus']] == list(range(90, 114, 2))
    assert affinity['emulator_cpus'] == [114, 116]
    assert read(directory / 'cache-precondition.json')['remaining_bytes'] == 0
    assert read(directory / 'process.json')['returncode'] == 0
    text = (directory / 'console.log').read_text(errors='replace').replace('\r', '')
    if arch == 'rv64':
        assert 'RISC-V Svvptc new-PTE visibility: enabled' in text
    report = text.split('MICRO_PROFILE_REPORT ' + case + '\n', 1)[1].split('MICRO_PROFILE_END ' + case, 1)[0]
    window = next(l.split() for l in report.splitlines() if l.startswith('window '))
    assert window[1] == '12' and int(window[4]) - int(window[3]) == 2_000_000_000
    histograms, counts = {}, {}
    for line in report.splitlines():
        fields = line.split()
        if fields and fields[0] == 'hist':
            assert len(fields) == 36
            histograms[fields[1]] = dict(total_ns=int(fields[2]), max_ns=int(fields[3]), samples=sum(map(int, fields[4:])))
        elif fields and fields[0] == 'count':
            assert len(fields) == 3
            counts[fields[1]] = int(fields[2])
    assert histograms['fault_failed']['samples'] == histograms['fault_retry']['samples'] == 0
    shape = None
    if case == 'private_rw':
        for key in ['file_mm_pin', 'file_domain_ref', 'file_read_pin', 'file_reserve', 'cow_identity', 'file_finish', 'fault_owner_graph', 'fault_owner_prepare', 'fault_owner_apply', 'fault_preimage', 'fault_pte_apply', 'fault_commit']:
            assert histograms[key]['samples'] == 4096, (arch, key, histograms[key])
        assert all(v == 0 for v in counts.values())
    else:
        assert all(row['case'] == case for row in result['rows'])
        assert result['inputs'][0]['case'] == case
        for key in ['protect_gate', 'protect_prepare', 'protect_snapshot', 'protect_apply', 'protect_commit']:
            assert histograms[key]['samples'] == 8, (arch, case, key)
        length = dict(protect_64k=64 * 1024, protect_2m=2 * 1024 * 1024, protect_16m=16 * 1024 * 1024)[case]
        assert counts['protect_base_pages'] == 8 * length // 4096
        assert counts['protect_leaves'] == counts['protect_4k_leaves'] + counts['protect_huge_leaves']
        shape = dict(leaves_per_call=counts['protect_leaves'] / 8,
                     base_leaves_per_call=counts['protect_4k_leaves'] / 8,
                     huge_leaves_per_call=counts['protect_huge_leaves'] / 8,
                     represented_base_pages_per_call=counts['protect_base_pages'] / 8)
    return dict(arch=arch, case=case, measurements=result['rows'], inputs=result.get('inputs', []), histograms=histograms, counts=counts, shape=shape, directory=str(directory))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    out = args.output.resolve()
    prepared = read(out / 'runs/prepared.json')
    matrix = read(out / 'runs/matrix.json')
    assert matrix['state'] == 'complete' and len(matrix['completed']) == 8
    rows = [audit_run(name, prepared) for name in matrix['completed']]
    root = Path(__file__).resolve().parents[3]
    configs = {}
    for arch, name in [('rv64', 'riscv64'), ('la64', 'loongarch64')]:
        config = tomllib.loads((Path(__file__).parent / f'build-{name}-metrics.toml').read_text())
        config['features'].remove('starry-kernel/venuos-fault-metrics')
        base = root / 'venuos/configs' / ('build-riscv64-qemu-fork-defer-flush.toml' if arch == 'rv64' else 'build-loongarch64-qemu-mprotect-unchanged.toml')
        assert config == tomllib.loads(base.read_text())
        configs[arch] = config
    summary = dict(passed=True, rows=rows, selected_configs=configs,
                   scope='One diagnostic window per ISA and case. Histograms are nested; counts are separate quantities. Instrumented durations are not native speedup evidence or a BuildStorm time budget.')
    (out / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
    for row in rows:
        print(row['arch'], row['case'], row['shape'] or {k: round(v['total_ns'] / 1e6, 3) for k, v in row['histograms'].items() if k in ['prepare_file_missing', 'file_mm_pin', 'file_domain_ref', 'file_read_pin', 'file_reserve', 'cow_identity', 'fault_owner_apply', 'local_tlb', 'remote_tlb']})


if __name__ == '__main__':
    main()
