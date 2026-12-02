#!/usr/bin/env python3
"""Run bounded MM diagnostics on frozen kernels and private official images."""
import argparse
import copy
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
spec = importlib.util.spec_from_file_location('file_campaign', HERE.parent / 'fault-publication/run.py')
campaign = importlib.util.module_from_spec(spec)
spec.loader.exec_module(campaign)
common = campaign.runner.common
read, write, sha = campaign.read, campaign.write, campaign.sha
CONFIGS = {a: HERE / f'build-{b}-metrics.toml' for a, b in [('rv64', 'riscv64'), ('la64', 'loongarch64')]}


def prepare(out, kernels, images_from):
    assert not out.exists(), out
    out.mkdir(parents=True)
    prepared = copy.deepcopy(read(images_from / 'prepared.json'))
    prepared['qemus'] = {}
    prepared['protect_programs'] = {}
    for arch, full in [('rv64', 'riscv64'), ('la64', 'loongarch64')]:
        compiler = Path.home() / f'opt/{full}-linux-musl-cross/bin/{full}-linux-musl-gcc'
        binary = out / f'protect-{arch}'
        command = [str(compiler), '-O2', '-static', '-std=c11', '-Wall', '-Wextra', '-Werror', str(HERE / 'protect.c'), '-o', str(binary)]
        with (out / f'compile-{arch}.log').open('w') as log:
            subprocess.run(command, stdout=log, stderr=subprocess.STDOUT, check=True)
        assert 'INTERP' not in subprocess.check_output(['readelf', '-lW', str(binary)], text=True)
        prepared['protect_programs'][arch] = dict(path=str(binary), sha256=sha(binary), command=command, compiler_sha256=sha(compiler))
        old = prepared['images'][arch]
        source = Path(old['path'])
        assert sha(source) == old['sha256']
        image = out / f'rootfs-{arch}.img'
        subprocess.run(['cp', '--reflink=auto', '--sparse=always', '--', str(source), str(image)], check=True)
        injection = out / f'inject-{arch}.commands'
        injection.write_text(f'write {binary} /venuos-protect-probe\nset_inode_field /venuos-protect-probe mode 0100755\n')
        with (out / f'inject-{arch}.log').open('w') as log:
            subprocess.run(['debugfs', '-w', '-f', str(injection), str(image)], stdout=log, stderr=subprocess.STDOUT, check=True)
        with (out / f'fsck-{arch}.log').open('w') as log:
            subprocess.run(['e2fsck', '-fn', str(image)], stdout=log, stderr=subprocess.STDOUT, check=True)
        readback = out / f'readback-{arch}'
        subprocess.run(['debugfs', '-R', f'dump /venuos-protect-probe {readback}', str(image)], capture_output=True, check=True)
        assert sha(readback) == sha(binary)
        prepared['images'][arch] = dict(path=str(image), sha256=sha(image), size=image.stat().st_size, mtime_ns=image.stat().st_mtime_ns, parent=old)
        directory = kernels / arch
        prepared['inputs'][arch]['venuos'] = dict(directory=str(directory), manifest=read(directory / 'manifest.json'))
        qemu = Path.home() / f'opt/qemu-10.0.2-stlbps/bin/qemu-system-{full}'
        prepared['qemus'][arch] = dict(path=str(qemu), sha256=sha(qemu))
    (out / 'qemu-bin').mkdir()
    for full in ['riscv64', 'loongarch64']:
        (out / 'qemu-bin' / f'qemu-system-{full}').symlink_to(HERE.parent / 'fault-publication/qemu-wrapper.py')
    prepared['hotspot_sources'] = {str(p.relative_to(ROOT)): sha(p) for p in [HERE / 'run.py', HERE / 'protect.c', *CONFIGS.values()]}
    prepared['scope'] = 'Diagnostic only, selected native configs plus bounded metrics. 12 vCPUs/8 GiB, guest CPU 0. Timings are not native speedup evidence.'
    write(out / 'prepared.json', prepared)


def run(out, arch, case):
    prepared = read(out / 'prepared.json')
    for key in ['sources', 'driver_sources', 'hotspot_sources']:
        for path, digest in prepared.get(key, {}).items():
            assert sha(ROOT / path) == digest, path
    directory = out / f'{arch}-{case}'
    directory.mkdir()
    info = prepared['images'][arch]
    image = Path(info['path'])
    assert image.stat().st_size == info['size'] and image.stat().st_mtime_ns == info['mtime_ns']
    source = Path(prepared['inputs'][arch]['venuos']['directory'])
    if arch == 'la64':
        shutil.copytree(source / 'assets/la64/esp', directory / 'esp')
        shutil.copyfile(source / 'assets/la64/vars-template.fd', directory / 'vars.fd')
    workload = '/venuos-file-read 1 private_rw' if case == 'private_rw' else '/venuos-protect-probe ' + case
    taskset = '/bin/busybox taskset -c 0' if arch == 'rv64' else '/glibc/busybox taskset 1'
    guest = taskset + ' ' + workload + r'''; rc=$?; if [ "$rc" -eq 0 ]; then printf '\nMICRO_RUN_%s\n' PASS; else printf '\nMICRO_RUN_%s:%s\n' FAIL "$rc"; fi'''
    config = common.config(directory, arch, image, guest)
    config.write_text(config.read_text().replace('"(?i)panic"', '"(?i)panicked at"'))
    command = ['cargo', 'xtask', 'starry', 'test', 'qemu', '--build-config', str(CONFIGS[arch]), '--qemu-config', str(config), '--rootfs', str(image), '--fixed-elf', str(source / 'assets' / arch / 'starryos')]
    env = os.environ.copy()
    env.update(MICRO_OUTPUT=str(out), MICRO_RUN_DIR=str(directory), MICRO_ARCH=arch, MICRO_SYSTEM='venuos', QEMU_BIN_DIR=str(out / 'qemu-bin'))
    env['PATH'] = str(out / 'qemu-bin') + os.pathsep + env['PATH']
    write(directory / 'command.json', dict(command=command, guest=guest, arch=arch, case=case))
    with image.open('rb') as stream, common.cold.residency_probe(stream) as cache:
        common.cold.cool_private_disk(stream, cache, directory)
        code, _ = common.capture(command, env, directory)
    assert code == 0
    collect_result(directory, arch, case)
    assert image.stat().st_mtime_ns == info['mtime_ns']
    return directory


def collect_result(directory, arch, case):
    # The shared capture helper's event stream contains only MICRO_ lines.
    # Parse all program records from the complete console without dropping
    # HOTSPOT_ success, failure, input or result lines.
    assert read(directory / 'process.json')['returncode'] == 0
    lines = [line.strip() for line in (directory / 'console.log').read_text(errors='replace').replace('\r', '').splitlines()]
    assert 'MICRO_RUN_PASS' in lines
    assert ('MICRO_ALL_PASSED' if case == 'private_rw' else 'HOTSPOT_ALL_PASSED') in lines
    assert not any(l.startswith(('MICRO_FAIL', 'MICRO_RUN_FAIL', 'HOTSPOT_FAIL:')) for l in lines)
    prefix = 'MICRO_RESULT ' if case == 'private_rw' else 'HOTSPOT_RESULT '
    rows = [json.loads(l[len(prefix):]) for l in lines if l.startswith(prefix)]
    assert len(rows) == (4 if case == 'private_rw' else 2)
    inputs = [json.loads(l.split(' ', 1)[1]) for l in lines if l.startswith('HOTSPOT_INPUT ')]
    if case != 'private_rw':
        assert len(inputs) == 1 and inputs[0]['operations'] == 8
        assert [r['stage'] for r in rows] == ['protect', 'post_write']
        assert rows[0]['operations'] == 8 and rows[1]['check'] == 11 * inputs[0]['length'] // 4096
    write(directory / 'results.json', dict(passed=True, arch=arch, case=case, rows=rows, inputs=inputs))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    sub = parser.add_subparsers(dest='action', required=True)
    p = sub.add_parser('prepare')
    p.add_argument('--kernels', type=Path, required=True)
    p.add_argument('--images-from', type=Path, required=True)
    sub.add_parser('matrix')
    sub.add_parser('resume')
    args = parser.parse_args()
    out = args.output.resolve()
    if args.action == 'prepare':
        prepare(out, args.kernels.resolve(), args.images_from.resolve())
        return
    path = out / 'matrix.json'
    sequence = [(arch, case) for arch in ['rv64', 'la64'] for case in ['private_rw', 'protect_64k', 'protect_2m', 'protect_16m']]
    if args.action == 'resume':
        state = read(path)
        assert state['state'] == 'failed' and state.get('resume_history')
        assert state['completed'] == [str(out / f'{arch}-{case}') for arch, case in sequence[:len(state['completed'])]]
        for directory in state['completed']:
            assert read(Path(directory) / 'results.json')['passed']
    else:
        assert not path.exists()
        state = dict(state='running', completed=[])
    patch = subprocess.check_output(['git', 'diff', 'HEAD', '--', '*.rs'], cwd=ROOT)
    try:
        state['state'] = 'running'
        for arch, case in sequence[len(state['completed']):]:
            assert subprocess.check_output(['git', 'diff', 'HEAD', '--', '*.rs'], cwd=ROOT) == patch
            state['current'] = dict(arch=arch, case=case)
            write(path, state)
            state['completed'].append(str(run(out, arch, case)))
            write(path, state)
        state['state'] = 'complete'
        write(path, state)
    except BaseException as error:
        state.update(state='failed', error=repr(error))
        write(path, state)
        raise


if __name__ == '__main__':
    main()
