#!/usr/bin/env python3
"""Validate frozen launches and summarize all matched file-read measurements."""
import argparse
import hashlib
import json
from pathlib import Path
import statistics

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--output', type=Path, required=True)
args = parser.parse_args(); out = args.output.resolve()
read = lambda p: json.loads(p.read_text())
prepared = read(out / 'prepared.json'); plan = read(out / 'matrix.json')
assert plan['state'] == 'complete' and len(plan['completed']) == 12
data = {}; caches = []; launches = []; checks = {}; cases = None; clock_checks = []
for name in plan['completed']:
    directory = Path(name); result = read(directory / 'results.json')
    assert result['passed'] and result['profile'] is None and len(result['rows']) == 29
    order = [r['case'] for r in result['rows']]
    if cases is None: cases = order
    assert order == cases
    arch, system, sample = result['arch'], result['system'], result['sample']
    for row in result['rows']:
        key = (arch, sample, row['case'])
        assert checks.setdefault(key, (row['check'],row['operations'],row['bytes'])) == (row['check'],row['operations'],row['bytes'])
        data.setdefault((arch,system,row['case']),[]).append(row)
    for cache in result['caches']:
        caches.append(dict(run=directory.name, **cache))
    launch = read(directory / 'qemu-actual.json'); affinity = read(directory / 'affinity.json')
    asset = prepared['inputs'][arch][system]['manifest']['assets'][arch]
    assert launch['qemu_sha256'] == asset['qemu_sha256']
    argv = launch['args']
    assert argv[argv.index('-smp')+1] == '12' and argv[argv.index('-m')+1] == '8G'
    assert argv[argv.index('-cpu')+1] == ('rv64,svvptc=on' if arch == 'rv64' else 'la464')
    assert not set(argv).intersection(('-plugin','-gdb','-icount'))
    assert any('snapshot=on' in a and prepared['images'][arch]['path'] in a for a in argv)
    if system == 'venuos':
        assert launch['kernel_sha256' if arch == 'rv64' else 'efi_sha256'] == asset['kernel_sha256']['starryos.bin']
        if arch == 'rv64': assert launch['initrd_sha256'] == asset['kernel_sha256']['starryos.initramfs.cpio']
        else:
            assert launch['firmware_sha256'] == asset['kernel_sha256']['code.fd']
            assert launch['vars_before_sha256'] == asset['kernel_sha256']['vars-template.fd']
    else: assert launch['kernel_sha256'] == asset['kernel_sha256']['linux.kernel']
    assert affinity['vcpu_cpus'] == list(range(90,114,2)) and affinity['emulator_cpus'] == [114,116]
    assert read(directory / 'cache-precondition.json')['remaining_bytes'] == 0
    assert read(directory / 'process.json')['returncode'] == 0
    events = read(directory / 'events.json')
    begins = {}; ends = {}
    for event in events:
        if event['line'].startswith('MICRO_BEGIN '): begins[event['line'].split(' ',1)[1]] = event['host_s']
        elif event['line'].startswith('MICRO_RESULT '): ends[json.loads(event['line'].split(' ',1)[1])['case']] = event['host_s']
    for row in result['rows']:
        if row['case'].endswith(('_first','_hot')) and row['case'] in begins:
            host = ends[row['case']]-begins[row['case']]
            clock_checks.append(dict(run=directory.name,case=row['case'],guest_s=row['ns']/1e9,host_s=host,difference_s=host-row['ns']/1e9))
    metadata = next(json.loads(e['line'].split(' ',1)[1]) for e in events if e['line'].startswith('MICRO_META '))
    assert metadata['cpu'] == 0 and not metadata['profiling']
    guest = read(directory / 'command.json')['guest']
    prefix = '/bin/busybox taskset -c 0' if arch == 'rv64' else '/glibc/busybox taskset 1'
    assert f'{prefix} /venuos-file-read {sample}' in guest
    launches.append(dict(run=directory.name, passed=True, page_size=metadata['page_size']))
rows = []
for case in cases:
    row = dict(case=case,architectures={})
    for arch in ['rv64','la64']:
        systems = {}
        for system in ['venuos','linux']:
            samples = sorted(data[arch,system,case],key=lambda r:r['sample']); assert len(samples) == 3
            values = [r['ns']/1e6 for r in samples]
            systems[system] = dict(samples=samples, median_ms=statistics.median(values), range_ms=[min(values),max(values)])
        row['architectures'][arch] = dict(systems=systems,venuos_over_linux=systems['venuos']['median_ms']/systems['linux']['median_ms'])
    rows.append(row)
summary = dict(rows=rows,caches=caches,native_runs=launches,host_clock_checks=clock_checks,scope='Three serial interleaved pairs per ISA. Identical static binary per ISA, current selected production configs frozen as in CPU/MM baseline. mincore observations are outside timers; they report backing residency, not PTE presence or hardware fault counts. Host spans contain serial and record boundaries; short hot-pass ratios can be layout/translation-sensitive.')
(out / 'summary.json').write_text(json.dumps(summary,indent=2)+'\n')
table = ['| 操作 | RV Venuos / ms | RV Linux / ms | RV 比值 | LA Venuos / ms | LA Linux / ms | LA 比值 |','| --- | ---: | ---: | ---: | ---: | ---: | ---: |']
for row in rows:
    cells = []
    for arch in ['rv64','la64']:
        a = row['architectures'][arch]; cells.extend([f"{a['systems'][s]['median_ms']:.3f}" for s in ['venuos','linux']]); cells.append(f"{a['venuos_over_linux']:.2f}")
    table.append('| `'+row['case']+'` | '+' | '.join(cells)+' |')
(out / 'table.md').write_text('\n'.join(table)+'\n'); print('\n'.join(table))
print('Cache observations:',len(caches),'fully resident:',sum(c['resident']==c['total'] for c in caches))
profiles = []
for variant in ['private_rw','private_ro']:
    directory = out/f'rv64-venuos-1-profile-{variant}'
    result = read(directory/'results.json'); assert result['passed']
    text = (directory/'console.log').read_text(errors='replace').replace('\r','')
    report = text.split('MICRO_PROFILE_REPORT '+variant+'\n',1)[1].split('MICRO_PROFILE_END '+variant,1)[0]
    lines = report.splitlines(); window = next(line.split() for line in lines if line.startswith('window '))
    assert window[1] == '9' and int(window[4])-int(window[3]) == 2_000_000_000
    histograms = {}
    for line in lines:
        fields = line.split()
        if fields and fields[0] == 'hist':
            assert len(fields) == 36
            histograms[fields[1]] = dict(total_ns=int(fields[2]),max_ns=int(fields[3]),count=sum(map(int,fields[4:])))
    assert histograms['fault_failed']['count'] == 0 and histograms['fault_retry']['count'] == 0
    first = next(row for row in result['rows'] if row['case'] == variant+'_first')
    assert first['ns'] < 1_800_000_000
    profiles.append(dict(variant=variant,run=directory.name,diagnostic_elapsed_ms=first['ns']/1e6,histograms=histograms,publication_rows=[line for line in lines if line.startswith(('file ','untracked ','around_','pi_target '))],scope='Existing metrics feature on the same production source/config. Diagnostic times include observer overhead; nested stages must not be summed. The bounded window covers the first read and then idle expiry, not the hot pass.'))
(out/'profiles-summary.json').write_text(json.dumps(profiles,indent=2)+'\n')
for profile in profiles:
    print('PROFILE',profile['variant'],profile['diagnostic_elapsed_ms'])
    for name in ['fault_handled','prepare_file_missing','mm_plan_wait','mm_plan_hold','mm_apply_wait','mm_apply_hold','cache_publish_wait','cache_publish_hold','local_tlb','remote_tlb']:
        print(name,profile['histograms'][name])
