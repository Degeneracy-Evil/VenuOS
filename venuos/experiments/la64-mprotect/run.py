#!/usr/bin/env python3
"""Compare the existing LA64 mprotect shortcut with the frozen CPU/MM program."""
import argparse
import copy
import datetime
import importlib.util
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
spec = importlib.util.spec_from_file_location('fault_campaign', HERE.parent / 'fault-publication/run.py')
campaign = importlib.util.module_from_spec(spec)
spec.loader.exec_module(campaign)
common = campaign.runner.common
read, write, sha = campaign.read, campaign.write, campaign.sha
CONTROL = ROOT / 'venuos/configs/build-loongarch64-qemu-heap-prefault.toml'
CANDIDATE = ROOT / 'venuos/configs/build-loongarch64-qemu-mprotect-unchanged.toml'


def prepare(out, control_kernels, candidate_kernels, images_from):
    assert not (out / 'prepared.json').exists()
    out.mkdir(parents=True, exist_ok=True)
    old = read(ROOT / 'venuos/logs/cpu-mm-probes-20261130/prepared.json')
    image_info = read(images_from / 'prepared.json')['images']['la64']
    image = Path(image_info['path'])
    assert sha(image) == image_info['sha256']
    binary = old['binaries']['la64']
    assert sha(Path(binary['path'])) == binary['sha256']
    readback = out / 'readback-probe'
    subprocess.run(['debugfs', '-R', f'dump /venuos-micro {readback}', str(image)],
                   check=True, capture_output=True)
    assert sha(readback) == binary['sha256']
    for variant, kernels in [('control', control_kernels), ('candidate', candidate_kernels)]:
        directory = out / variant
        directory.mkdir()
        prepared = copy.deepcopy(old)
        prepared['inputs'] = {'la64': prepared['inputs']['la64']}
        source = kernels / 'la64'
        prepared['inputs']['la64']['venuos'] = dict(directory=str(source), manifest=read(source / 'manifest.json'))
        private = directory / 'rootfs-la64.img'
        private.hardlink_to(image)
        prepared['images'] = {'la64': dict(image_info, path=str(private), parent=str(image))}
        prepared['binaries'] = {'la64': binary}
        qemu = Path.home() / 'opt/qemu-10.0.2-stlbps/bin/qemu-system-loongarch64'
        prepared['qemus'] = {'la64': dict(path=str(qemu), sha256=sha(qemu))}
        wrappers = directory / 'qemu-bin'
        wrappers.mkdir()
        (wrappers / 'qemu-system-loongarch64').symlink_to(HERE.parent / 'fault-publication/qemu-wrapper.py')
        prepared['scope'] = 'LA64 only. Unchanged frozen CPU/MM binary, repaired QEMU, 12 vCPUs/8 GiB, scale 4. Existing mprotect-unchanged feature is the only configuration difference.'
        write(directory / 'prepared.json', prepared)
    write(out / 'prepared.json', dict(control_kernels=str(control_kernels), candidate_kernels=str(candidate_kernels),
                                     images_from=str(images_from), program=binary,
                                     sources={str(p.relative_to(ROOT)): sha(p) for p in [HERE / 'run.py', CONTROL, CANDIDATE]}))


def matrix(out):
    prepared = read(out / 'prepared.json')
    for name, digest in prepared['sources'].items():
        assert sha(ROOT / name) == digest
    status = out / 'matrix.json'
    assert not status.exists()
    source_patch = subprocess.check_output(['git', 'diff', 'HEAD', '--', '*.rs'], cwd=ROOT)
    (out / 'native-source.patch').write_bytes(source_patch)
    state = dict(state='running', completed=[], scale=4, started=datetime.datetime.now().astimezone().isoformat())
    original_config = common.config

    def config(*args):
        path = original_config(*args)
        path.write_text(path.read_text().replace('"(?i)panic"', '"(?i)panicked at"'))
        return path

    common.config = config
    try:
        for sample, order in enumerate([['linux', 'control', 'candidate'], ['candidate', 'linux', 'control'], ['control', 'candidate', 'linux']], 1):
            for variant in order:
                assert subprocess.check_output(['git', 'diff', 'HEAD', '--', '*.rs'], cwd=ROOT) == source_patch
                system = 'linux' if variant == 'linux' else 'venuos'
                directory = out / ('control' if variant == 'linux' else variant)
                common.CONFIGS['la64'] = CANDIDATE if variant == 'candidate' else CONTROL
                state['current'] = dict(sample=sample, variant=variant)
                write(status, state)
                run = common.run_one(directory, 'la64', system, sample, 4, 'default', 'all', f'la64-{variant}-{sample}')
                state['completed'].append(dict(sample=sample, variant=variant, directory=str(run)))
                write(status, state)
        state.update(state='complete', finished=datetime.datetime.now().astimezone().isoformat())
        write(status, state)
    except BaseException as error:
        state.update(state='failed', error=repr(error))
        write(status, state)
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    sub = parser.add_subparsers(dest='action', required=True)
    p = sub.add_parser('prepare')
    p.add_argument('--control-kernels', type=Path, required=True)
    p.add_argument('--candidate-kernels', type=Path, required=True)
    p.add_argument('--images-from', type=Path, required=True)
    sub.add_parser('matrix')
    args = parser.parse_args()
    out = args.output.resolve()
    if args.action == 'prepare':
        prepare(out, args.control_kernels.resolve(), args.candidate_kernels.resolve(), args.images_from.resolve())
    else:
        matrix(out)


if __name__ == '__main__':
    main()
