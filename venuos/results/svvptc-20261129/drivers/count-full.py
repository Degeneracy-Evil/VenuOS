#!/usr/bin/env python3
"""Count emitted address-translation instructions in independent frozen Linux/Venuos runs."""

import argparse
import copy
import importlib
import json
from pathlib import Path
import shlex
import subprocess
import sys

ROOT = Path('/home/wzy/Venuos')
sys.path.insert(0, str(ROOT / 'venuos/scripts'))
base = importlib.import_module('buildstorm-baseline')
cold = importlib.import_module('run-frozen-buildstorm')
base.TARGETS = {'rv64': (base.TARGETS['rv64'][0], 12, 'riscv64')}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--system', choices=('linux', 'venuos'), required=True)
    parser.add_argument('--plugin', type=Path, required=True)
    parser.add_argument('--smoke', action='store_true')
    parser.add_argument('--source', type=Path, required=True)
    parser.add_argument('--svvptc', choices=('on','off'), required=True)
    args = parser.parse_args()
    output, plugin = args.output.resolve(), args.plugin.resolve()
    calibration=json.loads((plugin.parent/'calibration-counts.json').read_text())
    expected=json.loads((plugin.parent/'calibration-validation.json').read_text())
    continuation=expected['markers']['marker_end']
    edges={kind:{} for kind in expected['expected']}
    for site in calibration['sites']:
        assert sum(edge['count'] for edge in site['callers'])==site['count']
        for edge in site['callers']:
            assert edge['cpu']==0
            ra=int(edge['ra'],16)
            table=edges[site['kind']]
            table[ra]=table.get(ra,0)+edge['count']
    wanted={kind:{0:1} for kind in expected['expected']}
    for kind in ('sfence_global_all','sfence_global_page'):
        wanted[kind][continuation]=100
    assert edges==wanted,(edges,wanted)
    base.write_json(plugin.parent/'caller-calibration-validation.json',
                    dict(passed=True,plugin_sha256=base.sha256(plugin),actual=edges,expected=wanted,
                         scope='exact loop counts with both zero and known nonzero RA; out-of-window instructions excluded'))
    reference = json.loads((ROOT / 'venuos/logs/linux-comparison-rv12-20261127/plan.json').read_text())
    if args.system == 'linux':
        source = Path(reference['inputs']['rv64']['linux']['directory'])
    else:
        source = args.source.resolve()
    saved = json.loads((source / 'manifest.json').read_text())
    manifest = copy.deepcopy(saved)
    asset = manifest['assets']['rv64']
    base.verify_kernel_files(source / 'assets/rv64', asset)
    diagnostic = ROOT / 'venuos/logs/timer-sstc-20261127/counting/rv64-1'
    original = diagnostic / 'rootfs.img'
    digest = json.loads((diagnostic / 'manifest.json').read_text())['assets']['rv64']['image_sha256']
    cold.check_hash(original, digest)
    output.mkdir(parents=True, exist_ok=False)
    (output / 'assets').symlink_to(source / 'assets', target_is_directory=True)
    image = output / 'rootfs.img'
    subprocess.run(['cp', '--reflink=auto', '--sparse=always', '--', original, image], check=True)
    cold.check_hash(image, digest)
    asset.update(image=str(image), image_sha256=digest, smp=12, memory='8G')
    command = [ROOT / 'venuos/scripts/run-qemu.sh', '--arch', 'rv64', '--image', image,
               '--smp', '12', '--mem', '8G', '--dry-run']
    if args.system == 'linux':
        command += ['--kernel', 'linux', '--kernel-bin', source / 'assets/rv64/linux.kernel',
                    '--append', 'root=/dev/vda rw console=ttyS0,115200 earlycon init=/bin/sh']
    else:
        command += ['--kernel', 'starry', '--kernel-bin', source / 'assets/rv64/starryos.bin',
                    '--initrd', source / 'assets/rv64/starryos.initramfs.cpio']
    qemu = shlex.split(subprocess.check_output(list(map(str, command)), cwd=ROOT, text=True))
    # Pin both counting and timing work to the official emulator version.
    cold.check_hash(Path(qemu[0]), asset['qemu_sha256'])
    qemu[qemu.index('-cpu')+1] += ',svvptc='+args.svvptc
    qemu += ['-plugin', f'{plugin},out={output}/mmu-counts.json']
    guest = '/bin/sh /venuos-arch-diagnostic.sh'
    if args.smoke:
        guest = ('mkdir -p /proc; mount -t proc proc /proc 2>/dev/null; '
                 '/venuos-arch-begin; cat /proc/uptime; sleep 1; '
                 '/venuos-arch-end; echo IRQ_READ_SMOKE_PASS')
    manifest.update(svvptc=args.svvptc, affinity_mode='qmp-vcpu', requested_node=1, official_workload=not args.smoke,
        measurement='translation-instruction-count', instrumented=True, guest_command=guest,
        frozen_input=str(source), plugin_sha256=base.sha256(plugin),
        plugin_source_sha256=base.sha256(ROOT / 'venuos/logs/mmu-instructions-20261129/plugin.c'),
        driver_sha256=base.sha256(Path(__file__)))
    base.write_json(output / 'manifest.json', manifest)
    with image.open('r+b') as stream, cold.residency_probe(stream) as probe:
        cold.cool_private_disk(stream, probe, output)
        from profile_observer import run as observed_count
        result = observed_count(base, output, manifest, 'rv64', 1, 14400, qemu_command=qemu)
    console=(output/'rv64-1/console.log').read_text(errors='replace')
    assert 'RISC-V Svvptc new-PTE visibility: '+('enabled' if args.svvptc=='on' else 'disabled') in console
    data = json.loads((output / 'mmu-counts.json').read_text())
    if not result['ok'] or not data['started'] or not data['stopped'] or not data['sites']:
        raise RuntimeError('complete, bounded MMU instruction profile required')
    totals = {kind: sum(row['count'] for row in data['sites'] if row['kind'] == kind)
              for kind in ('satp_read','satp_write_instruction','sfence_global_all','sfence_global_page','sfence_asid_all','sfence_asid_page','fence_i')}
    for row in data['sites']:
        assert sum(row['cpus']) == row['count'] and len(row['cpus']) == 12
        assert sum(edge['count'] for edge in row['callers']) == row['count']
        for cpu in range(12):
            assert sum(edge['count'] for edge in row['callers'] if edge['cpu']==cpu)==row['cpus'][cpu]
    affinity = json.loads((output / 'rv64-1/affinity.json').read_text())
    placement = {k: affinity[k] for k in reference['expected_placement']}
    if placement != reference['expected_placement']:
        raise RuntimeError('profile physical placement differs from twelve-core reference')
    base.verify_kernel_files(source / 'assets/rv64', asset)
    cold.check_hash(image, digest)
    cold.check_hash(Path(qemu[0]), asset['qemu_sha256'])
    summary = dict(system=args.system, totals=totals, result=result, placement=placement,
        counts_sha256=base.sha256(output / 'mmu-counts.json'),
        scope='Explicit guest markers adjacent to official T0/T1; diagnostic time only; not a performance result.')
    base.write_json(output / 'summary.json', summary)
    print(json.dumps(summary), flush=True)


if __name__ == '__main__':
    main()
