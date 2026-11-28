#!/usr/bin/env python3
"""Run separate, frozen 12-vCPU BuildStorm stack or function-entry profiles."""

import argparse
import copy
import importlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess

timer = importlib.import_module('buildstorm-timer-experiment')
profile = importlib.import_module('buildstorm-profile')
base, cold, ROOT = timer.base, timer.cold, timer.ROOT
SOURCES = {
    'rv64': ROOT / 'venuos/logs/timer-sstc-20261127/candidate',
    'la64': ROOT / 'venuos/logs/mossos-20261123/frozen92-original-la64',
}


def run(output, arch, mode):
    source = SOURCES[arch]
    saved = json.loads((source / 'manifest.json').read_text())
    manifest = copy.deepcopy(saved)
    asset = manifest['assets'][arch]
    base.verify_kernel_files(source / 'assets' / arch, asset)
    if mode == 'entries':
        diagnostic = ROOT / f'venuos/logs/timer-sstc-20261127/counting/{arch}-1'
        original = diagnostic / 'rootfs.img'
        expected = json.loads((diagnostic / 'manifest.json').read_text())['assets'][arch]['image_sha256']
    else:
        original, expected = Path(asset['image']), asset['image_sha256']
    cold.check_hash(original, expected)
    output.mkdir(parents=True)
    (output / 'assets').symlink_to(source / 'assets', target_is_directory=True)
    image = output / 'rootfs.img'
    timer.command(['cp', '--reflink=auto', '--sparse=always', original, image])
    cold.check_hash(image, expected)
    manifest.update(affinity_mode='qmp-vcpu', requested_node=1, official_workload=True,
                    measurement=mode, instrumented=True,
                    guest_command='/bin/sh /glibc/buildstorm_testcode.sh',
                    frozen_input=dict(directory=str(source), manifest_sha256=base.sha256(source / 'manifest.json')),
                    driver_sha256=base.sha256(Path(__file__)))
    asset.update(image=str(image), image_sha256=expected, smp=12, memory='8G')
    env = os.environ.copy()
    frozen = source / 'assets' / arch
    if arch == 'la64':
        shutil.copytree(frozen / 'esp', output / 'esp')
        shutil.copy2(frozen / 'vars-template.fd', output / 'vars.fd')
        env.update(STARRY_ESP=str(output / 'esp'), STARRY_VARS=str(output / 'vars.fd'),
                   OVMF_CODE=str(frozen / 'code.fd'))
    command = [ROOT / 'venuos/scripts/run-qemu.sh', '--arch', arch, '--image', image,
               '--kernel-bin', frozen / 'starryos.bin', '--smp', '12', '--mem', '8G', '--dry-run']
    if arch == 'rv64':
        command += ['--initrd', frozen / 'starryos.initramfs.cpio']
    qemu = shlex.split(subprocess.check_output(list(map(str, command)), env=env, cwd=ROOT, text=True))
    if mode == 'stacks':
        qemu[0] = str(Path.home() / 'opt/qemu-11.1.1/bin' / f'qemu-system-{base.TARGETS[arch][2]}')
        qemu += profile.qperf_arguments(frozen / 'starryos', output / f'{arch}-1/qperf.bin',
                                       99, max_depth=256, queue_size=4096, callback_stride=1024)
        manifest['sampling'] = dict(frequency_hz=99, max_depth=256, callback_stride=1024,
                                    policy='global host-time budget, kernel execution gated; not CPU time or call counts')
        manifest['plugin_sha256'] = base.sha256(ROOT / 'tools/qperf/target/release/libqperf.so')
    else:
        entry = importlib.import_module('buildstorm-entry-profile')
        qemu += entry.prepare(output, frozen / 'starryos', arch)
        manifest['guest_command'] = '/bin/sh /venuos-arch-diagnostic.sh'
    asset.update(qemu=qemu[0], qemu_sha256=base.sha256(Path(qemu[0])),
                 qemu_version=subprocess.check_output([qemu[0], '--version'], text=True).splitlines()[0])
    base.write_json(output / 'manifest.json', manifest)
    with image.open('r+b') as stream, cold.residency_probe(stream) as residency:
        cold.cool_private_disk(stream, residency, output)
        result = base.run_round(output, manifest, arch, 1, 14400, qemu_command=qemu)
    base.verify_kernel_files(frozen, asset)
    cold.check_hash(image, expected)
    cold.check_hash(Path(qemu[0]), asset['qemu_sha256'])
    if not result['ok']:
        raise ValueError('complete official BuildStorm profile failed')
    if mode == 'stacks':
        result['coverage'] = profile.analyze_qperf(output, arch, result)
    base.write_json(output / 'profile-result.json', result)
    base.write_json(output / 'status.json', dict(state='complete', arch=arch, result=result))
    print(json.dumps(dict(arch=arch, mode=mode, result=result)), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['stacks', 'entries'])
    parser.add_argument('--arch', choices=SOURCES)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    arches = [args.arch] if args.arch else list(SOURCES)
    for arch in arches:
        run(args.output.resolve() / arch, arch, args.mode)


if __name__ == '__main__':
    main()
