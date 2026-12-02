#!/usr/bin/env python3
"""Run the existing MM, private-file and executable-file regressions unchanged."""
import argparse
import copy
import importlib.util
import os
from pathlib import Path
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
spec = importlib.util.spec_from_file_location('publication_campaign', HERE / 'run.py')
campaign = importlib.util.module_from_spec(spec)
spec.loader.exec_module(campaign)
common = campaign.runner.common
read, write, sha = campaign.read, campaign.write, campaign.sha
CASES = {'private': ('test-private-cache-backing', 'PRIVATE_CACHE_BACKING_PASSED'),
         'mm': ('mm-transition-safety', 'ALL TESTS PASSED'),
         'exec': ('syscall-test-exec-cache', 'STARRY_EXEC_CACHE_OK')}


def prepare(out, images_from):
    assert not out.exists()
    out.mkdir(parents=True)
    parent = read(images_from / 'prepared.json')
    prepared = copy.deepcopy(parent)
    prepared['programs'] = {}
    prepared['images'] = {}
    prepared['builds'] = []
    for arch, full in [('rv64', 'riscv64'), ('la64', 'loongarch64')]:
        prepared['programs'][arch] = {}
        compiler = Path.home() / f'opt/{full}-linux-musl-cross/bin/{full}-linux-musl-gcc'
        for name, (case, marker) in CASES.items():
            source = ROOT / 'test-suit/starryos/qemu/system' / case
            build = out / f'build-{arch}-{name}'
            commands = [['cmake', '-S', str(source), '-B', str(build),
                         '-DCMAKE_SYSTEM_NAME=Linux', '-DCMAKE_C_COMPILER=' + str(compiler),
                         '-DCMAKE_BUILD_TYPE=Release', '-DCMAKE_EXE_LINKER_FLAGS=-static'],
                        ['cmake', '--build', str(build), '--parallel', '2']]
            with (out / f'build-{arch}-{name}.log').open('w') as log:
                for command in commands:
                    subprocess.run(command, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
            binary = build / case
            headers = subprocess.check_output(['readelf', '-lW', str(binary)], text=True)
            assert 'INTERP' not in headers
            prepared['programs'][arch][name] = dict(path=str(binary), sha256=sha(binary), marker=marker,
                                                   source=str(source), source_sha256=sha(source / 'src/main.c'))
            prepared['builds'].append(dict(arch=arch, case=case, commands=commands, compiler_sha256=sha(compiler)))
        info = parent['images'][arch]
        image = out / f'rootfs-{arch}.img'
        assert sha(Path(info['path'])) == info['sha256']
        subprocess.run(['cp', '--reflink=auto', '--sparse=always', '--', info['path'], str(image)], check=True)
        lines = []
        for name, program in prepared['programs'][arch].items():
            lines += [f"write {program['path']} /venuos-check-{name}", f'set_inode_field /venuos-check-{name} mode 0100755']
        commands = out / f'inject-{arch}.commands'
        commands.write_text('\n'.join(lines) + '\n')
        with (out / f'inject-{arch}.log').open('w') as log:
            subprocess.run(['debugfs', '-w', '-f', str(commands), str(image)], stdout=log, stderr=subprocess.STDOUT, check=True)
        for name, program in prepared['programs'][arch].items():
            dump = out / f'readback-{arch}-{name}'
            subprocess.run(['debugfs', '-R', f'dump /venuos-check-{name} {dump}', str(image)], check=True, capture_output=True)
            assert sha(dump) == program['sha256']
        with (out / f'fsck-{arch}.log').open('w') as log:
            subprocess.run(['e2fsck', '-fn', str(image)], stdout=log, stderr=subprocess.STDOUT, check=True)
        prepared['images'][arch] = dict(path=str(image), sha256=sha(image), size=image.stat().st_size,
                                        mtime_ns=image.stat().st_mtime_ns, parent=info)
    wrappers = out / 'qemu-bin'
    wrappers.mkdir()
    for full in ['riscv64', 'loongarch64']:
        (wrappers / f'qemu-system-{full}').symlink_to(HERE / 'qemu-wrapper.py')
    prepared['functional_sources'] = {str(p.relative_to(ROOT)): sha(p) for p in [HERE / 'functional.py', HERE / 'qemu-wrapper.py']}
    write(out / 'prepared.json', prepared)


def matrix(out, rv_kernel, la_kernel):
    prepared = read(out / 'prepared.json')
    for arch, directory in [('rv64', rv_kernel), ('la64', la_kernel)]:
        prepared['inputs'][arch]['venuos'] = dict(directory=str(directory), manifest=read(directory / 'manifest.json'))
    write(out / 'prepared.json', prepared)
    state = dict(state='running', completed=[])
    status = out / 'functional.json'
    assert not status.exists()
    write(status, state)
    try:
        for arch in ['rv64', 'la64']:
            for system in ['linux', 'venuos']:
                for name, digest in prepared['functional_sources'].items():
                    assert sha(ROOT / name) == digest
                run = out / f'{arch}-{system}'
                run.mkdir()
                image = Path(prepared['images'][arch]['path'])
                env = os.environ.copy()
                env.update(QEMU_BIN_DIR=str(out / 'qemu-bin'), MICRO_OUTPUT=str(out), MICRO_RUN_DIR=str(run),
                           MICRO_ARCH=arch, MICRO_SYSTEM=system)
                env['PATH'] = str(out / 'qemu-bin') + os.pathsep + env['PATH']
                guest = '''status=0; for test_case in private mm exec; do /venuos-check-$test_case; rc=$?; if [ "$rc" -ne 0 ]; then printf '\\nFUNCTION_%s:%s:%s\\n' FAIL "$test_case" "$rc"; status=1; break; fi; done; if [ "$status" -eq 0 ]; then printf '\\nFUNCTION_ALL_%s\\n' PASS; fi'''
                source = Path(prepared['inputs'][arch][system]['directory'])
                if system == 'venuos':
                    if arch == 'la64':
                        shutil.copytree(source / 'assets/la64/esp', run / 'esp')
                        shutil.copyfile(source / 'assets/la64/vars-template.fd', run / 'vars.fd')
                    config = common.config(run, arch, image, guest)
                    config.write_text(config.read_text().replace('MICRO_RUN_PASS', 'FUNCTION_ALL_PASS')
                                      .replace('MICRO_FAIL', 'FUNCTION_FAIL').replace('MICRO_RUN_FAIL', 'FUNCTION_FAIL')
                                      .replace('"(?i)panic"', '"(?i)panicked at"'))
                    build = common.CONFIGS[arch] if arch == 'rv64' else ROOT / 'venuos/configs/build-loongarch64-qemu-mprotect-unchanged.toml'
                    command = ['cargo', 'xtask', 'starry', 'test', 'qemu', '--build-config', str(build),
                               '--qemu-config', str(config), '--rootfs', str(image), '--fixed-elf', str(source / 'assets' / arch / 'starryos')]
                else:
                    busybox = '/bin/busybox' if arch == 'rv64' else '/glibc/busybox'
                    command = [str(ROOT / 'venuos/scripts/run-qemu.sh'), '--arch', arch, '--kernel', 'linux',
                               '--kernel-bin', str(source / 'assets' / arch / 'linux.kernel'), '--image', str(image),
                               '--smp', '12', '--mem', '8G', '--append', 'root=/dev/vda rw console=ttyS0,115200 earlycon init=/bin/sh',
                               '--cmd', 'mount -t proc proc /proc; mount -t sysfs sysfs /sys; ' + guest + f'; {busybox} poweroff -f',
                               '--wait', '10', '--timeout', '600', '--log', str(run / 'serial.log')]
                write(run / 'command.json', dict(command=command, guest=guest, arch=arch, system=system))
                code, _ = common.capture(command, env, run)
                text = (run / 'console.log').read_text(errors='replace').replace('\r', '')
                assert code == 0 and '\nFUNCTION_ALL_PASS\n' in text
                assert '\nFUNCTION_FAIL:' not in text
                for name, program in prepared['programs'][arch].items():
                    assert program['marker'] in text, name
                assert image.stat().st_mtime_ns == prepared['images'][arch]['mtime_ns']
                write(run / 'results.json', dict(passed=True, arch=arch, system=system, cases=list(CASES)))
                state['completed'].append(str(run))
                write(status, state)
        state['state'] = 'complete'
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
    p.add_argument('--images-from', type=Path, required=True)
    r = sub.add_parser('matrix')
    r.add_argument('--rv-kernel', type=Path, required=True)
    r.add_argument('--la-kernel', type=Path, required=True)
    args = parser.parse_args()
    if args.action == 'prepare':
        prepare(args.output.resolve(), args.images_from.resolve())
    else:
        matrix(args.output.resolve(), args.rv_kernel.resolve(), args.la_kernel.resolve())


if __name__ == '__main__':
    main()
