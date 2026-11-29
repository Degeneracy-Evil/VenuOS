#!/usr/bin/env python3
"""Run frozen twelve-vCPU BuildStorm with context-aware trap boundary accounting."""
import argparse
import copy
import importlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess

flame = importlib.import_module('buildstorm-flame')
probe = importlib.import_module('prepare-trap-boundary')
base, cold, ROOT = flame.base, flame.cold, flame.ROOT
base.TARGETS['rv64'] = (base.TARGETS['rv64'][0], 12, 'riscv64')


def run(output, arch, plugin, smoke):
    source = flame.SOURCES[arch]
    manifest = copy.deepcopy(json.loads((source/'manifest.json').read_text()))
    asset = manifest['assets'][arch]
    frozen = source/'assets'/arch
    base.verify_kernel_files(frozen, asset)
    diagnostic = ROOT/f'venuos/logs/timer-sstc-20261127/counting/{arch}-1'
    original = diagnostic/'rootfs.img'
    digest = json.loads((diagnostic/'manifest.json').read_text())['assets'][arch]['image_sha256']
    cold.check_hash(original, digest)
    output.mkdir(parents=True, exist_ok=False)
    (output/'assets').symlink_to(source/'assets', target_is_directory=True)
    image = output/'rootfs.img'
    subprocess.run(['cp', '--reflink=auto', '--sparse=always', '--', original, image], check=True)
    cold.check_hash(image, digest)
    boundaries = probe.prepare(output, frozen/'starryos', arch)
    words = {}
    for kind in ('begin', 'end'):
        marker = output/f'marker-{kind}.elf'
        marker.write_bytes((diagnostic/f'count-{kind}.readback').read_bytes())
        section = output/f'marker-{kind}.text'
        subprocess.run([flame.timer.LLVM/'llvm-objcopy', '--dump-section', f'.text={section}',
                        marker, output/f'marker-{kind}-copy.elf'], check=True)
        words[kind] = int.from_bytes(section.read_bytes()[:4], 'little')
    env = os.environ.copy()
    if arch == 'la64':
        shutil.copytree(frozen/'esp', output/'esp')
        shutil.copy2(frozen/'vars-template.fd', output/'vars.fd')
        env.update(STARRY_ESP=str(output/'esp'), STARRY_VARS=str(output/'vars.fd'),
                   OVMF_CODE=str(frozen/'code.fd'))
    command = [ROOT/'venuos/scripts/run-qemu.sh', '--arch', arch, '--image', image,
               '--kernel-bin', frozen/'starryos.bin', '--smp', '12', '--mem', '8G', '--dry-run']
    if arch == 'rv64':
        command += ['--initrd', frozen/'starryos.initramfs.cpio']
    qemu = shlex.split(subprocess.check_output(list(map(str, command)), env=env, cwd=ROOT, text=True))
    cold.check_hash(Path(qemu[0]), asset['qemu_sha256'])
    qemu += ['-plugin', f'{plugin},sites={output}/sites.tsv,out={output}/boundaries-raw.json,begin={words["begin"]:x},end={words["end"]:x}']
    guest = '/bin/sh /venuos-arch-diagnostic.sh; rc=$?; sleep 2; (exit "$rc")'
    if smoke:
        guest = ('/venuos-arch-begin; '
                 '(i=0; while [ "$i" -lt 30 ]; do /bin/true; i=$((i+1)); done) & '
                 'sleep 2; wait; /venuos-arch-end; sleep 2; echo TRAP_BOUNDARY_SMOKE_PASS')
    manifest.update(affinity_mode='qmp-vcpu', requested_node=1, official_workload=not smoke,
        measurement='context-aware-trap-boundaries', instrumented=True, guest_command=guest,
        frozen_input=str(source), plugin_sha256=base.sha256(plugin),
        plugin_source_sha256=base.sha256(ROOT/'venuos/probes/trap-boundary/plugin.c'),
        driver_sha256=base.sha256(Path(__file__)),
        preparer_sha256=base.sha256(ROOT/'venuos/scripts/prepare-trap-boundary.py'),
        boundaries=boundaries, marker_words=words)
    asset.update(image=str(image), image_sha256=digest, smp=12, memory='8G')
    base.write_json(output/'manifest.json', manifest)
    with image.open('r+b') as stream, cold.residency_probe(stream) as residency:
        cold.cool_private_disk(stream, residency, output)
        result = base.run_round(output, manifest, arch, 1, 14400, qemu_command=qemu)
    if not result['ok']:
        raise ValueError('incomplete guest workload')
    data = probe.aggregate(json.loads((output/'boundaries-raw.json').read_text()))
    reference = json.loads((ROOT/'venuos/logs/linux-comparison-rv12-20261127/plan.json').read_text())['expected_placement']
    affinity = json.loads((output/f'{arch}-1/affinity.json').read_text())
    assert {key: affinity[key] for key in reference} == reference
    base.verify_kernel_files(frozen, asset)
    cold.check_hash(image, digest)
    cold.check_hash(Path(qemu[0]), asset['qemu_sha256'])
    data.update(arch=arch, smoke=smoke, result=result,
                raw_sha256=base.sha256(output/'boundaries-raw.json'))
    base.write_json(output/'summary.json', data)
    base.write_json(output/'status.json', dict(state='complete', arch=arch, result=result))
    print(json.dumps(data), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=flame.SOURCES, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--plugin', type=Path, required=True)
    parser.add_argument('--smoke', action='store_true')
    args = parser.parse_args()
    run(args.output.resolve(), args.arch, args.plugin.resolve(), args.smoke)


if __name__ == '__main__':
    main()
