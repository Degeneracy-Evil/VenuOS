#!/usr/bin/env python3
"""Check launches, retain raw samples, and compare the file-read stages."""
import argparse
import json
from pathlib import Path
import statistics


def read(path):
    return json.loads(path.read_text())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    out = args.output.resolve()
    rows = {}
    profiles = []
    launches = []
    checks = {}
    cycles = {}
    clock_checks = []
    expected_qemu = dict(rv64='fd06fc48621ee070a0ab32425c636616a3da7e5e2c875012f3b02ab57a694704',
                         la64='7c5de24013ee5c62357fb316648a33020e2df3bcfc4cea1622c6d9da4826ffc4')
    for campaign in sorted(out.iterdir()):
        # Functional cases share the frozen images but have a different result
        # schema and are validated separately from the timing measurements.
        if campaign.name == 'functional':
            continue
        if not campaign.is_dir() or not (campaign / 'prepared.json').exists():
            continue
        prepared = read(campaign / 'prepared.json')
        for run in sorted(campaign.iterdir()):
            if not run.is_dir() or not (run / 'results.json').exists():
                continue
            result = read(run / 'results.json')
            assert result['passed']
            arch, system = result['arch'], result['system']
            launch = read(run / 'qemu-actual.json')
            assert launch['qemu_sha256'] == prepared['qemus'][arch]['sha256']
            assert launch['qemu_sha256'] == expected_qemu[arch]
            argv = launch['args']
            assert argv[argv.index('-smp') + 1] == '12'
            assert argv[argv.index('-m') + 1] == '8G'
            assert argv[argv.index('-cpu') + 1] == ('rv64,svvptc=on' if arch == 'rv64' else 'la464')
            assert not set(argv).intersection(['-plugin', '-gdb', '-icount'])
            assert any('snapshot=on' in x and 'rootfs-' + arch + '.img' in x for x in argv)
            affinity = read(run / 'affinity.json')
            assert affinity['vcpu_cpus'] == list(range(90, 114, 2))
            assert affinity['emulator_cpus'] == [114, 116]
            assert read(run / 'cache-precondition.json')['remaining_bytes'] == 0
            assert read(run / 'process.json')['returncode'] == 0
            asset = prepared['inputs'][arch][system]['manifest']['assets'][arch]
            if result['profile']:
                asset = read(campaign / 'profile-kernel/manifest.json')['assets'][arch]
            key = ('kernel_sha256' if arch == 'rv64' else 'efi_sha256') if system == 'venuos' else 'kernel_sha256'
            name = 'starryos.bin' if system == 'venuos' else 'linux.kernel'
            assert launch[key] == asset['kernel_sha256'][name]
            if system == 'venuos' and arch == 'rv64':
                assert launch['initrd_sha256'] == asset['kernel_sha256']['starryos.initramfs.cpio']
                assert 'RISC-V Svvptc new-PTE visibility: enabled' in (run / 'console.log').read_text(errors='replace')
            if system == 'venuos' and arch == 'la64':
                assert launch['firmware_sha256'] == asset['kernel_sha256']['code.fd']
                assert launch['vars_before_sha256'] == asset['kernel_sha256']['vars-template.fd']
            assert all(c['resident'] == c['total'] for c in result['caches'])
            launches.append(dict(run=str(run.relative_to(out)), arch=arch, system=system, profile=result['profile']))
            if result['profile']:
                text = (run / 'console.log').read_text(errors='replace').replace('\r', '')
                report = text.split('MICRO_PROFILE_REPORT ' + result['profile'] + '\n', 1)[1]
                report = report.split('MICRO_PROFILE_END ' + result['profile'], 1)[0]
                window = next(line.split() for line in report.splitlines() if line.startswith('window '))
                assert window[1] in ['10', '11']
                assert int(window[4]) - int(window[3]) == 2_000_000_000
                histograms = {}
                for line in report.splitlines():
                    fields = line.split()
                    if fields and fields[0] == 'hist':
                        assert len(fields) == 36
                        histograms[fields[1]] = dict(total_ms=int(fields[2]) / 1e6,
                                                    max_ns=int(fields[3]), count=sum(map(int, fields[4:])))
                assert histograms['fault_failed']['count'] == 0
                assert histograms['fault_retry']['count'] == 0
                first = next(r for r in result['rows'] if r['case'] == result['profile'] + '_first')
                assert first['ns'] < 1_800_000_000
                if result['profile'] == 'private_rw':
                    for name in ['prepare_file_missing', 'fault_preimage', 'fault_pte_apply', 'fault_owner_prepare', 'fault_owner_apply', 'fault_commit']:
                        assert histograms[name]['count'] == first['operations'] == 4096
                profiles.append(dict(run=str(run.relative_to(out)), version=int(window[1]),
                                     first_ms=first['ns'] / 1e6, histograms=histograms))
                continue
            begins = {}
            for event in read(run / 'events.json'):
                if event['line'].startswith('MICRO_BEGIN '):
                    begins[event['line'].split(' ', 1)[1]] = event['host_s']
                elif event['line'].startswith('MICRO_RESULT '):
                    row = json.loads(event['line'].split(' ', 1)[1])
                    if row['case'] in begins:
                        host_s = event['host_s'] - begins[row['case']]
                        clock_checks.append(dict(run=str(run.relative_to(out)), case=row['case'],
                                                 guest_s=row['ns'] / 1e9, host_s=host_s,
                                                 difference_s=host_s - row['ns'] / 1e9))
            for row in result['rows']:
                identity = (arch, row['case'])
                values = (row['operations'], row['bytes'], row['check'])
                assert checks.setdefault(identity, values) == values
                rows.setdefault((campaign.name, arch, system, row['case']), []).append(row['ns'] / 1e6)
            for row in result['rows']:
                if not row['case'].endswith('_map'):
                    continue
                prefix = row['case'][:-4]
                stages = [r for r in result['rows'] if r['case'] in [prefix + '_' + s for s in ['map', 'first', 'hot', 'unmap']]]
                assert len(stages) == 4
                cycles.setdefault((campaign.name, arch, system, prefix), []).append(sum(r['ns'] for r in stages) / 1e6)
    summary = dict(launches=launches, profiles=profiles, rows=[], cycles=[], comparisons=[], clock_checks=clock_checks)
    for (campaign, arch, system, case), samples in sorted(rows.items()):
        summary['rows'].append(dict(campaign=campaign, arch=arch, system=system, case=case,
                                    samples_ms=samples, median_ms=statistics.median(samples),
                                    range_ms=[min(samples), max(samples)]))
    for (campaign, arch, system, case), samples in sorted(cycles.items()):
        summary['cycles'].append(dict(campaign=campaign, arch=arch, system=system, case=case,
                                      samples_ms=samples, median_ms=statistics.median(samples),
                                      range_ms=[min(samples), max(samples)]))
    for family, data in [('stage', rows), ('cycle', cycles)]:
        for (campaign, arch, system, case), samples in sorted(data.items()):
            if campaign != 'candidate' or system != 'venuos':
                continue
            control = data['control', arch, system, case]
            linux = data['control', arch, 'linux', case]
            assert len(control) == len(samples) == len(linux) == 3
            baseline, optimized, reference = map(statistics.median, [control, samples, linux])
            summary['comparisons'].append(dict(family=family, arch=arch, case=case,
                                              control_ms=baseline, candidate_ms=optimized, linux_ms=reference,
                                              saved_percent=100 * (1 - optimized / baseline),
                                              control_over_linux=baseline / reference,
                                              candidate_over_linux=optimized / reference))
    (out / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
    print(json.dumps(summary, indent=2))


if __name__ == '__main__':
    main()
