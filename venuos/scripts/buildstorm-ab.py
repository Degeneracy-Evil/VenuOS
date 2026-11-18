#!/usr/bin/env python3
"""Compare two frozen kernels with interleaved, uninstrumented official runs."""

import argparse
import importlib
import json
import os
from pathlib import Path
import signal
import shutil
import statistics
import subprocess
import time
import tomllib

profile = importlib.import_module('buildstorm-profile')
base = profile.base


def read_manifest(directory):
    return json.loads((directory / 'manifest.json').read_text())


def prepare_candidate(output, control, config, arch):
    if tomllib.loads(config.read_text()).get('target') != base.TARGETS[arch][0]:
        raise ValueError('build config target does not match the requested architecture')
    if subprocess.check_output(['git', 'status', '--porcelain'], cwd=base.ROOT).strip():
        raise ValueError('commit source changes before freezing a candidate')
    commit = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=base.ROOT, text=True).strip()
    config_hash = base.sha256(config)
    source = read_manifest(control)
    output.mkdir(parents=True)
    build = ['bash', '-c', '. venuos/env.sh\ncargo xtask starry build --config "$1"', 'bash', str(config)]
    base.write_json(output / 'status.json', dict(state='building', command=build))
    try:
        with (output / 'build.log').open('w') as log:
            subprocess.run(build, cwd=base.ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
        if (subprocess.check_output(['git', 'status', '--porcelain'], cwd=base.ROOT).strip()
                or subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=base.ROOT, text=True).strip() != commit
                or base.sha256(config) != config_hash):
            raise ValueError('source/config changed during the build; refusing ambiguous provenance')
        manifest = base.freeze(output, [arch], True, source['requested_node'], control)
        frozen = output / 'assets' / arch
        release = base.ROOT / 'target' / base.TARGETS[arch][0] / 'release'
        for name in ('starryos', 'starryos.bin', 'starryos.axbt', 'starryos.axks'):
            shutil.copy2(release / name, frozen / name)
        if arch == 'la64':
            shutil.copy2(frozen / 'starryos.bin', frozen / 'esp/EFI/BOOT/BOOTLOONGARCH64.EFI')
        profile.prepare_symbols(output, arch, manifest)
        shutil.copy2(config, output / 'build-config.toml')
        manifest.update(commit=commit, measurement='prepared-kernel-variant',
                        source_worktree=dict(dirty=False),
                        build_config=dict(path=str(config), sha256=config_hash), build_command=build)
        for key in ('compile_shim_sha256', 'probe_sha256', 'original_image'):
            if key in source:
                manifest[key] = source[key]
        base.write_json(output / 'manifest.json', manifest)
        validate_inputs(control, output, arch)
        base.write_json(output / 'status.json', dict(state='prepared'))
    except BaseException as error:
        base.write_json(output / 'status.json', dict(state='failed', error=f'{type(error).__name__}: {error}'))
        raise


def validate_inputs(control, candidate, arch):
    manifests = [read_manifest(path) for path in (control, candidate)]
    left, right = manifests
    for manifest in manifests:
        if manifest.get('source_worktree', {}).get('dirty') is not False:
            raise ValueError('each kernel needs clean, recorded source provenance')
        if manifest.get('affinity_mode') != 'qmp-vcpu':
            raise ValueError('each input must use QMP vCPU pinning')
        asset = manifest['assets'][arch]
        if asset['smp'] != base.TARGETS[arch][1] or asset['memory'] != '8G':
            raise ValueError('input does not match the official CPU/memory shape')
    if left['requested_node'] != right['requested_node']:
        raise ValueError('host NUMA nodes differ')
    for key in ('qemu_sha256', 'image_sha256', 'smp', 'memory'):
        if left['assets'][arch][key] != right['assets'][arch][key]:
            raise ValueError(f'non-kernel input differs: {key}')
    if left['assets'][arch]['kernel_sha256']['starryos'] == right['assets'][arch]['kernel_sha256']['starryos']:
        raise ValueError('control and candidate kernel ELFs are identical')
    for path, manifest in zip((control, candidate), manifests):
        asset = manifest['assets'][arch]
        base.verify_kernel_files(path / 'assets' / arch, asset)
        for key in ('qemu', 'image'):
            if base.sha256(Path(asset[key])) != asset[key + '_sha256']:
                raise ValueError(f'{path}: {key} checksum mismatch')
    return manifests


def summarize(completed, rounds):
    samples = {name: [row['result']['elapsed_s'] for row in completed if row['variant'] == name]
               for name in ('control', 'candidate')}
    if any(len(values) != rounds for values in samples.values()) or any(not row['result']['ok'] for row in completed):
        raise ValueError('comparison requires all planned successful rounds')
    stats = {name: dict(samples_s=values, median_s=statistics.median(values),
                       min_s=min(values), max_s=max(values)) for name, values in samples.items()}
    change = 100 * (stats['candidate']['median_s'] / stats['control']['median_s'] - 1)
    return dict(variants=stats, candidate_change_percent=change,
                interpretation='Negative change means faster; three samples are a development screen, not statistical proof.')


def run_batch(output, control, candidate, arch, rounds):
    manifests = validate_inputs(control, candidate, arch)
    # Reverse the middle pair to avoid putting the candidate later in every pair.
    schedule = [(name, number) for number in range(1, rounds + 1)
                for name in (('control', 'candidate') if number % 2 else ('candidate', 'control'))]
    output.mkdir(parents=True)
    base.write_json(output / 'plan.json', dict(
        arch=arch, rounds=rounds, schedule=schedule,
        inputs={name: dict(directory=str(path), manifest=manifest)
                for name, path, manifest in zip(('control', 'candidate'), (control, candidate), manifests)},
        measurement='official timing without probes; same physical CPU placement across all runs'))
    completed = []
    placement = None
    try:
        for variant, number in schedule:
            name = f'{variant}-{number}'
            base.write_json(output / 'status.json', dict(state='running', run=name, pid=os.getpid(),
                completed=len(completed), total=len(schedule), updated=time.strftime('%Y-%m-%dT%H:%M:%S%z')))
            print(f'{time.ctime()} starting {name}', flush=True)
            source = control if variant == 'control' else candidate
            result = profile.run(output / name, source, arch, 'control', 19)
            actual = json.loads((output / name / f'{arch}-1' / 'affinity.json').read_text())
            current = {key: actual[key] for key in ('node', 'vcpu_cpus', 'emulator_cpus', 'reserved_cpus')}
            if placement is not None and placement != current:
                raise RuntimeError('physical CPU placement changed between runs')
            placement = current
            completed.append(dict(variant=variant, round=number, result=result))
            base.write_json(output / 'completed.json', completed)
        base.write_json(output / 'comparison.json', summarize(completed, rounds))
        base.write_json(output / 'status.json', dict(state='complete', completed=len(completed)))
    except BaseException as error:
        base.write_json(output / 'status.json', dict(state='failed', completed=len(completed),
            error=f'{type(error).__name__}: {error}'))
        raise


def interrupted(signum, _frame):
    raise KeyboardInterrupt(f'signal {signum}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--control', type=Path, required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--candidate', type=Path, help='prepared candidate for an A/B batch')
    mode.add_argument('--prepare-config', type=Path, help='build and freeze a candidate using this config')
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--arch', choices=base.TARGETS, default='la64')
    parser.add_argument('--rounds', type=int, default=3)
    args = parser.parse_args()
    if args.output.exists() or args.rounds < 3:
        parser.error('use a new output directory and at least three rounds per variant')
    signal.signal(signal.SIGINT, interrupted)
    signal.signal(signal.SIGTERM, interrupted)
    if args.prepare_config:
        prepare_candidate(args.output.resolve(), args.control.resolve(), args.prepare_config.resolve(), args.arch)
    else:
        run_batch(args.output.resolve(), args.control.resolve(), args.candidate.resolve(), args.arch, args.rounds)


if __name__ == '__main__':
    main()
