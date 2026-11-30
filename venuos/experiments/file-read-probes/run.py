#!/usr/bin/env python3
"""Run isolated file first-read experiments through the frozen CPU/MM launcher."""
import argparse
import copy
import datetime
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
COMMON = HERE.parent / 'cpu-mm-probes'
spec = importlib.util.spec_from_file_location('cpu_mm_runner', COMMON / 'run.py')
common = importlib.util.module_from_spec(spec)
spec.loader.exec_module(common)
read, write, sha = common.read, common.write, common.base.sha256


def prepare(out):
    out.mkdir(parents=True, exist_ok=True)
    if (out / 'prepared.json').exists():
        raise ValueError('already prepared; use a new output directory')
    old = read(ROOT / 'venuos/logs/cpu-mm-probes-20261130/prepared.json')
    prepared = copy.deepcopy(old)
    prepared['images'] = {}; prepared['binaries'] = {}; prepared['builds'] = []
    for arch, prefix in [('rv64', 'riscv64'), ('la64', 'loongarch64')]:
        compiler = Path.home() / f'opt/{prefix}-linux-musl-cross/bin/{prefix}-linux-musl-gcc'
        binary = out / f'probe-{arch}'
        command = [str(compiler), '-O2', '-fno-tree-vectorize', '-fno-builtin-memcpy', '-static', '-std=c11', '-Wall', '-Wextra', '-Werror', str(HERE / 'probe.c'), '-o', str(binary)]
        subprocess.run(command, check=True)
        prepared['builds'].append(dict(command=command, compiler_sha256=sha(compiler)))
        prepared['binaries'][arch] = dict(path=str(binary), sha256=sha(binary))
        previous = old['images'][arch]; source = Path(previous['path'])
        assert sha(source) == previous['sha256'], 'previous clean private image changed'
        image = out / f'rootfs-{arch}.img'; assert not image.exists()
        subprocess.run(['cp', '--reflink=auto', '--sparse=always', '--', str(source), str(image)], check=True)
        with (out / f'fsck-{arch}.log').open('w') as log:
            subprocess.run(['e2fsck', '-fn', str(image)], stdout=log, stderr=subprocess.STDOUT, check=True)
        command_file = out / f'inject-{arch}.commands'
        command_file.write_text(f'write {binary} /venuos-file-read\nset_inode_field /venuos-file-read mode 0100755\n')
        with (out / f'inject-{arch}.log').open('w') as log:
            subprocess.run(['debugfs', '-w', '-f', str(command_file), str(image)], stdout=log, stderr=subprocess.STDOUT, check=True)
        dump = out / f'readback-{arch}'
        subprocess.run(['debugfs', '-R', f'dump /venuos-file-read {dump}', str(image)], check=True, capture_output=True)
        assert sha(dump) == sha(binary)
        prepared['images'][arch] = dict(path=str(image), sha256=sha(image), size=image.stat().st_size, mtime_ns=image.stat().st_mtime_ns, original=previous['original'], original_sha256=previous['original_sha256'], private_source=str(source), private_source_sha256=previous['sha256'])
    wrappers = out / 'qemu-bin'; wrappers.mkdir()
    for name in ['qemu-system-riscv64', 'qemu-system-loongarch64']:
        (wrappers / name).symlink_to(COMMON / 'qemu-wrapper.py')
    paths = [HERE / 'probe.c', HERE / 'run.py', COMMON / 'run.py', COMMON / 'qemu-wrapper.py', COMMON / 'qemu-exec.py']
    prepared['sources'] = {str(p.relative_to(ROOT)): sha(p) for p in paths}
    prepared['scope'] = 'File first-read diagnostics; identical static binary per ISA. Same frozen production kernels and official QEMU as the CPU/MM experiment. Explicit pread warming before each condition. No kernel changes.'
    prepared['parent_prepared'] = str(ROOT / 'venuos/logs/cpu-mm-probes-20261130/prepared.json')
    write(out / 'prepared.json', prepared)
    print('PREPARED', out, flush=True)


def run_one(out, arch, system, sample, profile=None):
    prepared = read(out / 'prepared.json')
    for path, digest in prepared['sources'].items(): assert sha(ROOT / path) == digest, path
    run = out / (f'{arch}-{system}-{sample}' + (f'-profile-{profile}' if profile else '')); run.mkdir()
    image_info = prepared['images'][arch]; image = Path(image_info['path'])
    assert image.stat().st_size == image_info['size'] and image.stat().st_mtime_ns == image_info['mtime_ns']
    assert sha(Path(prepared['binaries'][arch]['path'])) == prepared['binaries'][arch]['sha256']
    source = Path(prepared['inputs'][arch][system]['directory'])
    config = common.CONFIGS[arch]
    if profile:
        assert arch == 'rv64' and system == 'venuos'
        source = out / 'profile-kernel'
        config = HERE / 'build-riscv64-metrics.toml'
        prepared['inputs'][arch][system] = dict(directory=str(source), manifest=read(source / 'manifest.json'))
        # The wrapper reads a separate manifest; leave native input provenance immutable.
        manifest_dir = run / 'wrapper-inputs'; manifest_dir.mkdir()
        write(manifest_dir / 'prepared.json', prepared)
        wrapper_output = manifest_dir
        os.link(image, manifest_dir / 'rootfs-rv64.img')
        image = manifest_dir / 'rootfs-rv64.img'
    else: wrapper_output = out
    env = os.environ.copy()
    env.update(MICRO_OUTPUT=str(wrapper_output), MICRO_RUN_DIR=str(run), MICRO_ARCH=arch, MICRO_SYSTEM=system, QEMU_BIN_DIR=str(out / 'qemu-bin'))
    env['PATH'] = str(out / 'qemu-bin') + os.pathsep + env['PATH']
    tool = '/bin/busybox' if arch == 'rv64' else '/glibc/busybox'
    taskset = tool + (' taskset -c 0' if arch == 'rv64' else ' taskset 1')
    workload = f'{taskset} /venuos-file-read {sample}' + (f' {profile}' if profile else '')
    guest = workload + '''; rc=$?; if [ "$rc" -eq 0 ]; then printf '\\nMICRO_RUN_%s\\n' PASS; else printf '\\nMICRO_RUN_%s:%s\\n' FAIL "$rc"; fi'''
    if system == 'venuos':
        if arch == 'la64':
            shutil.copytree(source / 'assets/la64/esp', run / 'esp')
            shutil.copyfile(source / 'assets/la64/vars-template.fd', run / 'vars.fd')
        qemu_config = common.config(run, arch, image, guest)
        command = ['cargo','xtask','starry','test','qemu','--build-config',str(config),'--qemu-config',str(qemu_config),'--rootfs',str(image),'--fixed-elf',str(source / 'assets' / arch / 'starryos')]
    else:
        command = [str(ROOT / 'venuos/scripts/run-qemu.sh'),'--arch',arch,'--kernel','linux','--kernel-bin',str(source / 'assets' / arch / 'linux.kernel'),'--image',str(image),'--smp','12','--mem','8G','--append','root=/dev/vda rw console=ttyS0,115200 earlycon init=/bin/sh','--cmd','mount -t proc proc /proc; mount -t sysfs sysfs /sys; '+guest+f'; {tool} poweroff -f','--wait','10','--timeout','600','--log',str(run / 'serial.log')]
    write(run / 'command.json', dict(command=command, guest=guest, arch=arch, system=system, sample=sample, profile=profile, wrapper_output=str(wrapper_output)))
    with image.open('rb') as stream, common.cold.residency_probe(stream) as cache:
        common.cold.cool_private_disk(stream, cache, run)
        code, events = common.capture(command, env, run)
    assert code == 0, ('launcher exit', code)
    lines = [e['line'] for e in events]
    assert 'MICRO_ALL_PASSED' in lines and 'MICRO_RUN_PASS' in lines
    assert not any(line.startswith(('MICRO_FAIL','MICRO_RUN_FAIL')) for line in lines)
    rows = [json.loads(line.split(' ',1)[1]) for line in lines if line.startswith('MICRO_RESULT ')]
    caches = [json.loads(line.split(' ',1)[1]) for line in lines if line.startswith('MICRO_CACHE ')]
    assert len(rows) == (4 if profile else 29) and len({r['case'] for r in rows}) == len(rows)
    assert all(r['sample'] == sample and r['ns'] > 0 for r in rows)
    assert image.stat().st_mtime_ns == image_info['mtime_ns']
    write(run / 'results.json', dict(passed=True, arch=arch, system=system, sample=sample, profile=profile, rows=rows, caches=caches))
    return run


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    sub = parser.add_subparsers(dest='action', required=True); sub.add_parser('prepare'); sub.add_parser('matrix')
    run = sub.add_parser('run'); run.add_argument('--arch', choices=['rv64','la64'], required=True)
    run.add_argument('--system', choices=['linux','venuos'], required=True); run.add_argument('--sample', type=int, default=1)
    run.add_argument('--profile', choices=['private_rw','private_ro'])
    args = parser.parse_args(); out = args.output.resolve()
    if args.action == 'prepare': prepare(out)
    elif args.action == 'run': run_one(out,args.arch,args.system,args.sample,args.profile)
    else:
        path = out / 'matrix.json'; assert not path.exists()
        state = dict(state='running', started=datetime.datetime.now().astimezone().isoformat(), completed=[]); write(path,state)
        try:
            for sample in range(1,4):
                for arch in ['rv64','la64']:
                    for system in (['linux','venuos'] if sample % 2 else ['venuos','linux']):
                        state['current'] = dict(arch=arch,system=system,sample=sample); write(path,state)
                        directory = run_one(out,arch,system,sample)
                        state['completed'].append(str(directory)); write(path,state)
            state.update(state='complete',finished=datetime.datetime.now().astimezone().isoformat()); write(path,state)
        except BaseException as error:
            state.update(state='failed',error=repr(error)); write(path,state); raise


if __name__ == '__main__': main()
