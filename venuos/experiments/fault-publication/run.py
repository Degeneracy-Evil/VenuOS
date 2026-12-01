#!/usr/bin/env python3
"""Reuse the frozen file-read workload with selected kernels and repaired QEMU."""
import argparse
import copy
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
spec = importlib.util.spec_from_file_location('file_read', HERE.parent / 'file-read-probes/run.py')
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)
read, write, sha = runner.read, runner.write, runner.sha


def prepare(out, kernels, images_from):
    assert not out.exists(), out
    out.mkdir(parents=True)
    source = ROOT / 'venuos/logs/file-read-probes-20261130'
    prepared = copy.deepcopy(read(source / 'prepared.json'))
    prepared['qemus'] = {}
    for arch, executable in [('rv64', 'riscv64'), ('la64', 'loongarch64')]:
        qemu = Path.home() / f'opt/qemu-10.0.2-stlbps/bin/qemu-system-{executable}'
        prepared['qemus'][arch] = dict(path=str(qemu), sha256=sha(qemu))
        previous = prepared['images'][arch]
        original = ((images_from / f'rootfs-{arch}.img') if images_from else Path(previous['path']))
        assert sha(original) == previous['sha256']
        image = out / f'rootfs-{arch}.img'
        if images_from:
            # All launches enforce snapshot=on. Reuse this campaign's immutable
            # private bytes; the original public image is never linked here.
            image.hardlink_to(original)
        else:
            subprocess.run(['cp', '--reflink=auto', '--sparse=always', '--', str(original), str(image)], check=True)
        assert sha(image) == previous['sha256']
        previous.update(path=str(image), size=image.stat().st_size, mtime_ns=image.stat().st_mtime_ns,
                        parent=str(original))
        if kernels and (kernels / arch / 'manifest.json').exists():
            directory = kernels / arch
            prepared['inputs'][arch]['venuos'] = dict(directory=str(directory), manifest=read(directory / 'manifest.json'))
    wrappers = out / 'qemu-bin'
    wrappers.mkdir()
    for executable in ['riscv64', 'loongarch64']:
        (wrappers / f'qemu-system-{executable}').symlink_to(HERE / 'qemu-wrapper.py')
    prepared['scope'] = 'Unchanged frozen file-read program; repaired QEMU; explicit kernel selection. Serial 12-vCPU/8-GiB runs.'
    prepared['driver_sources'] = {str(p.relative_to(ROOT)): sha(p) for p in [HERE / 'run.py', HERE / 'qemu-wrapper.py']}
    write(out / 'prepared.json', prepared)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    sub = parser.add_subparsers(dest='action', required=True)
    p = sub.add_parser('prepare')
    p.add_argument('--kernels', type=Path)
    p.add_argument('--images-from', type=Path)
    f = sub.add_parser('freeze')
    f.add_argument('--arch', choices=['rv64', 'la64'], required=True)
    f.add_argument('--config', type=Path, required=True)
    r = sub.add_parser('run')
    r.add_argument('--arch', choices=['rv64', 'la64'], required=True)
    r.add_argument('--system', choices=['venuos', 'linux'], default='venuos')
    r.add_argument('--sample', type=int, default=1)
    r.add_argument('--profile', choices=['private_rw', 'private_ro'])
    args = parser.parse_args()
    out = args.output.resolve()
    if args.action == 'freeze':
        assert not out.exists(), out
        out.mkdir(parents=True)
        manifest = runner.common.base.freeze(out, [args.arch], True, 1)
        manifest['assets'][args.arch]['smp'] = 12
        manifest['build_config'] = dict(path=str(args.config.resolve()), sha256=sha(args.config))
        manifest['source_patch_sha256'] = sha(out / 'working-tree.patch')
        write(out / 'manifest.json', manifest)
        runner.common.base.verify_kernel_files(out / 'assets' / args.arch, manifest['assets'][args.arch])
        return
    if args.action == 'prepare':
        prepare(out, args.kernels.resolve() if args.kernels else None,
                args.images_from.resolve() if args.images_from else None)
        return
    prepared = read(out / 'prepared.json')
    for path, digest in prepared['driver_sources'].items():
        assert sha(ROOT / path) == digest, path
    original_config = runner.common.config

    def config(*args):
        path = original_config(*args)
        path.write_text(path.read_text().replace('"(?i)panic"', '"(?i)panicked at"'))
        return path

    runner.common.config = config
    runner.run_one(out, args.arch, args.system, args.sample, args.profile)


if __name__ == '__main__':
    main()
