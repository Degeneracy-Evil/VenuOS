#!/usr/bin/env python3
"""Run isolated Linux RV64 CSR/nop injections with the frozen BuildStorm workload."""

import argparse
import copy
import datetime
import importlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'venuos/scripts'))
base = importlib.import_module('buildstorm-baseline')
cold = importlib.import_module('run-frozen-buildstorm')
base.TARGETS = {'rv64': (base.TARGETS['rv64'][0], 12, 'riscv64')}
REFERENCE = ROOT / 'venuos/logs/linux-comparison-rv12-20261127/plan.json'


def stamp():
    return datetime.datetime.now().astimezone().isoformat()


def prepare(args):
    reference = json.loads(REFERENCE.read_text())
    original = reference['inputs']['rv64']['linux']
    previous = original['manifest']['assets']['rv64']
    base.verify_kernel_files(Path(original['directory']) / 'assets/rv64', previous)
    inputs = args.output / 'input'
    frozen = inputs / 'assets/rv64'
    frozen.mkdir(parents=True)
    for source, name in ((args.kernel_tree / 'arch/riscv/boot/Image', 'linux.kernel'),
                         (args.kernel_tree / '.config', 'linux.config')):
        shutil.copy2(source, frozen / name)
    old_config = (Path(original['directory']) / 'assets/rv64/linux.config').read_text()
    new_config = (frozen / 'linux.config').read_text()
    def settings(text):
        return dict(line.split('=', 1) for line in text.splitlines() if line.startswith('CONFIG_'))
    old, new = settings(old_config), settings(new_config)
    config_delta = {k: [old.get(k), new.get(k)] for k in old.keys() | new.keys() if old.get(k) != new.get(k)}
    # Kconfig records the installed rustc even when Linux Rust support is off.
    assert old.get('CONFIG_RUST') != 'y' and new.get('CONFIG_RUST') != 'y'
    assert not (config_delta.keys() - {'CONFIG_RUSTC_VERSION'}), config_delta
    asset = copy.deepcopy(previous)
    asset['kernel_sha256'] = {p.name: base.sha256(p) for p in frozen.iterdir()}
    asset['smp'] = 12
    saved = dict(kernel_kind='linux', linux_version='6.12.116', assets={'rv64': asset})
    base.write_json(inputs / 'manifest.json', saved)
    plan = dict(started=stamp(), head=subprocess.check_output(
        ['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        source_kernel_tree=str(args.kernel_tree), input=str(inputs), manifest=saved,
        schedule=args.sequence.split(','), smoke=args.smoke, config_delta=config_delta,
        allowed_cpus=sorted(os.sched_getaffinity(0)),
        expected_placement=reference['expected_placement'],
        reference_sha256=base.sha256(REFERENCE),
        driver_sha256=base.sha256(Path(__file__)),
        method='Serial fresh cold snapshots; official QEMU 10.0.2; 12 vCPUs/8 GiB; same Node 1 physical cores. CSR/nop modes have counters disabled. count mode is separate diagnostic.')
    base.write_json(args.output / 'plan.json', plan)
    return plan


def snapshot(label):
    return (f'echo IRQR_SNAPSHOT_{label}; '
            'cat /proc/venuos_irq_probe; cat /proc/interrupts; '
            'cat /proc/stat; cat /proc/vmstat; '
            f'echo IRQR_END_{label}; ')


def run_one(args, plan, number, mode):
    directory = args.output / f'{number:02d}-{mode.replace(":", "-")}'
    directory.mkdir()
    inputs = Path(plan['input'])
    saved = plan['manifest']
    asset = copy.deepcopy(saved['assets']['rv64'])
    base.verify_kernel_files(inputs / 'assets/rv64', asset)
    for key in ('qemu', 'image'):
        cold.check_hash(Path(asset[key]), asset[key + '_sha256'])
    image = directory / 'rootfs.img'
    subprocess.run(['cp', '--reflink=auto', '--sparse=always', '--', asset['image'], image], check=True)
    cold.check_hash(image, asset['image_sha256'])
    asset['image'] = str(image)
    guest = 'mkdir -p /proc; mount -t proc proc /proc; ' + snapshot('BEFORE')
    guest += ('echo IRQR_SMOKE_PASS; irqrc=0; ' if plan['smoke'] else
              '/bin/sh /glibc/buildstorm_testcode.sh; irqrc=$?; ')
    guest += snapshot('AFTER') + '(exit "$irqrc")'
    manifest = dict(kernel_kind='linux', assets={'rv64': asset}, started=stamp(),
        affinity_mode='qmp-vcpu', requested_node=1,
        measurement='linux-irq-read-' + mode, guest_command=guest,
        official_workload=not plan['smoke'])
    (directory / 'assets').symlink_to(inputs / 'assets', target_is_directory=True)
    base.write_json(directory / 'manifest.json', manifest)
    command = [ROOT / 'venuos/scripts/run-qemu.sh', '--arch', 'rv64', '--kernel', 'linux',
        '--kernel-bin', inputs / 'assets/rv64/linux.kernel', '--image', image,
        '--smp', '12', '--mem', '8G', '--append',
        'root=/dev/vda rw console=ttyS0,115200 earlycon init=/bin/sh v_irq_probe=' + mode,
        '--dry-run']
    qemu = shlex.split(subprocess.check_output(list(map(str, command)), cwd=ROOT, text=True))
    with image.open('r+b') as stream, cold.residency_probe(stream) as probe:
        cold.cool_private_disk(stream, probe, directory)
        result = base.run_round(directory, manifest, 'rv64', 1, 7200, qemu_command=qemu)
    text = (directory / 'rv64-1/console.log').read_text(errors='replace').replace('\r', '')
    kind, repeats = mode.split(':')
    expected = f'mode={"csr" if kind == "csr" else "nop"} repeats={repeats} counters={"on" if kind == "count" else "off"}'
    if expected not in text or 'IRQR_END_AFTER' not in text:
        raise RuntimeError('probe mode or final snapshot missing')
    snapshots = {}
    for label in ('BEFORE', 'AFTER'):
        matches = re.findall(rf'(?m)^IRQR_SNAPSHOT_{label}\n(.*?)^IRQR_END_{label}$', text, re.S)
        if len(matches) != 1:
            raise RuntimeError(f'exactly one {label} snapshot required')
        if len(re.findall(r'(?m)^cpu=\d+ calls=\d+$', matches[0])) != 12 or not re.search(r'(?m)^pgfault \d+$', matches[0]):
            raise RuntimeError(f'{label} proc snapshot incomplete')
        snapshots[label] = matches[0]
    base.write_json(directory / 'snapshots.json', snapshots)
    affinity = json.loads((directory / 'rv64-1/affinity.json').read_text())
    placement = {k: affinity[k] for k in plan['expected_placement']}
    if placement != plan['expected_placement']:
        raise RuntimeError('physical placement differs from twelve-core reference')
    base.verify_kernel_files(inputs / 'assets/rv64', asset)
    cold.check_hash(image, asset['image_sha256'])
    cold.check_hash(Path(asset['qemu']), asset['qemu_sha256'])
    if not result['ok']:
        raise RuntimeError(f'workload failed: {result}')
    return dict(number=number, mode=mode, result=result, placement=placement,
                directory=str(directory), finished=stamp())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--kernel-tree', type=Path, required=True)
    parser.add_argument('--sequence', default='nop:1,csr:1,csr:8,nop:8,csr:1,nop:1')
    parser.add_argument('--smoke', action='store_true')
    parser.add_argument('--resume', action='store_true')
    args = parser.parse_args()
    args.output, args.kernel_tree = args.output.resolve(), args.kernel_tree.resolve()
    if not all(re.fullmatch(r'(?:nop|csr|count):(?:[0-9]|[1-5][0-9]|6[0-4])', m)
               for m in args.sequence.split(',')):
        parser.error('sequence must contain nop/csr/count with 0..64 repeats')
    if args.resume:
        plan = json.loads((args.output / 'plan.json').read_text())
    else:
        args.output.mkdir(parents=True, exist_ok=False)
        plan = prepare(args)
    completed = args.output / 'completed.json'
    rows = json.loads(completed.read_text()) if completed.exists() else []
    try:
        for i in range(len(rows), len(plan['schedule'])):
            mode = plan['schedule'][i]
            base.write_json(args.output / 'status.json', dict(state='running', mode=mode,
                completed=len(rows), total=len(plan['schedule']), pid=os.getpid(), updated=stamp()))
            print(stamp(), 'starting', i+1, mode, flush=True)
            rows.append(run_one(args, plan, i+1, mode))
            base.write_json(completed, rows)
            print(stamp(), 'finished', json.dumps(rows[-1]), flush=True)
        base.write_json(args.output / 'status.json', dict(state='complete', completed=len(rows), finished=stamp()))
    except BaseException as error:
        base.write_json(args.output / 'status.json', dict(state='failed', completed=len(rows), error=repr(error), updated=stamp()))
        raise


if __name__ == '__main__':
    main()
