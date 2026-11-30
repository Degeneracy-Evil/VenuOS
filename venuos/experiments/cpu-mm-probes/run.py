#!/usr/bin/env python3
"""Prepare static probes on private official images and run serial OS pairs."""
import argparse
import datetime
import hashlib
import importlib
import json
import os
from pathlib import Path
import selectors
import shlex
import shutil
import signal
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / 'venuos/scripts'))
base = importlib.import_module('buildstorm-baseline')
cold = importlib.import_module('run-frozen-buildstorm')
INPUTS = {
    'rv64': {
        'venuos': ROOT / 'venuos/logs/fork-pte-flush-20261129/candidate',
        'linux': ROOT / 'venuos/logs/linux-comparison-20261127/inputs/linux-rv64',
    },
    'la64': {
        'venuos': ROOT / 'venuos/logs/cpu-mm-probes-20261130/candidate-la64',
        'linux': ROOT / 'venuos/logs/linux-comparison-20261127/inputs/linux-la64',
    },
}
CONFIGS = {
    'rv64': ROOT / 'venuos/configs/build-riscv64-qemu-fork-defer-flush.toml',
    'la64': ROOT / 'venuos/configs/build-loongarch64-qemu-heap-prefault.toml',
}

def read(path):
    return json.loads(path.read_text())

def write(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n')

def prepare(out):
    out.mkdir(parents=True, exist_ok=True)
    if (out / 'prepared.json').exists():
        raise ValueError('already prepared; use a different output directory')
    inputs = {}
    for arch, sources in INPUTS.items():
        inputs[arch] = {}
        for kind, directory in sources.items():
            manifest = read(directory / 'manifest.json')
            base.verify_kernel_files(directory / 'assets' / arch, manifest['assets'][arch])
            assert base.sha256(Path(manifest['assets'][arch]['qemu'])) == manifest['assets'][arch]['qemu_sha256']
            inputs[arch][kind] = dict(directory=str(directory), manifest=manifest)
    binaries = {}; images = {}; builds = []
    for arch, prefix in [('rv64', 'riscv64'), ('la64', 'loongarch64')]:
        compiler = Path.home() / 'opt' / (prefix + '-linux-musl-cross/bin') / (prefix + '-linux-musl-gcc')
        binary = out / ('probe-' + arch)
        command = [str(compiler), '-O2', '-fno-tree-vectorize', '-fno-builtin-memcpy', '-static', '-pthread', '-std=c11', '-Wall', '-Wextra', '-Werror', str(HERE / 'probe.c'), '-o', str(binary)]
        subprocess.run(command, check=True)
        builds.append(dict(command=command, compiler_sha256=base.sha256(compiler), version=subprocess.check_output([str(compiler), '--version'], text=True).splitlines()[0]))
        binaries[arch] = dict(path=str(binary), sha256=base.sha256(binary))
        asset = inputs[arch]['linux']['manifest']['assets'][arch]
        original = Path(asset['image']); digest = base.sha256(original)
        assert digest == asset['image_sha256']
        image = out / ('rootfs-' + arch + '.img')
        assert not image.exists()
        subprocess.run(['cp', '--reflink=auto', '--sparse=always', '--', str(original), str(image)], check=True)
        with (out / ('fsck-' + arch + '.log')).open('w') as log:
            repair = subprocess.run(['e2fsck', '-fy', str(image)], stdout=log, stderr=subprocess.STDOUT)
            assert repair.returncode in (0, 1), ('private rootfs recovery', arch, repair.returncode)
            checked = subprocess.run(['e2fsck', '-fn', str(image)], stdout=log, stderr=subprocess.STDOUT)
            assert checked.returncode == 0, ('private rootfs check', arch, checked.returncode)
        commands = out / ('inject-' + arch + '.commands')
        commands.write_text(f'write {binary} /venuos-micro\nset_inode_field /venuos-micro mode 0100755\n')
        with (out / ('inject-' + arch + '.log')).open('w') as log:
            subprocess.run(['debugfs', '-w', '-f', str(commands), str(image)], stdout=log, stderr=subprocess.STDOUT, check=True)
        dump = out / ('readback-' + arch)
        subprocess.run(['debugfs', '-R', f'dump /venuos-micro {dump}', str(image)], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        assert base.sha256(dump) == binaries[arch]['sha256']
        assert base.sha256(original) == digest
        images[arch] = dict(path=str(image), sha256=base.sha256(image), size=image.stat().st_size, mtime_ns=image.stat().st_mtime_ns, original=str(original), original_sha256=digest)
    wrapper_dir = out / 'qemu-bin'; wrapper_dir.mkdir()
    for name in ['qemu-system-riscv64', 'qemu-system-loongarch64']:
        (wrapper_dir / name).symlink_to(HERE / 'qemu-wrapper.py')
    sources = {str(p.relative_to(ROOT)): base.sha256(p) for p in [HERE / 'probe.c', HERE / 'run.py', HERE / 'qemu-wrapper.py', HERE / 'qemu-exec.py']}
    write(out / 'prepared.json', dict(inputs=inputs, binaries=binaries, images=images, builds=builds, sources=sources, rv_firmware_sha256=base.sha256(Path('/home/wzy/opt/qemu-10.0.2/share/qemu/opensbi-riscv64-generic-fw_dynamic.bin')), scope='Diagnostic workloads on private copies of official images; unchanged official QEMU; static identical binary per ISA; frozen RV64 fork candidate and selected LA64 production kernel. No BuildStorm score.'))
    print('PREPARED', out, flush=True)

def config(run, arch, image, command):
    args = ['-machine', 'virt', '-cpu', 'rv64' if arch == 'rv64' else 'la464', '-nographic', '-m', '8G', '-smp', '12', '-drive', f'id=disk0,if=none,format=raw,file={image}']
    if arch == 'rv64':
        args += ['-bios', 'default', '-device', 'virtio-blk-device,drive=disk0,bus=virtio-mmio-bus.0', '-device', 'virtio-net-device,netdev=net0', '-netdev', 'user,id=net0']
    else:
        args += ['-device', 'virtio-blk-pci,drive=disk0', '-device', 'virtio-net-pci,netdev=net0', '-netdev', 'user,id=net0']
    # TOML basic strings and JSON strings share the escaping needed here.
    text = 'args = ' + json.dumps(args) + '\nuefi = ' + ('false' if arch == 'rv64' else 'true') + '\nto_bin = true\ntimeout = 600\n'
    text += 'shell_check_steps = [{ shell_prefix = "# ", shell_cmd = ' + json.dumps(command) + ', success_regex = [' + json.dumps(r'(?m)^MICRO_RUN_PASS\s*$') + '] }]\n'
    text += 'fail_regex = ["MICRO_FAIL", "(?m)^MICRO_RUN_FAIL", "(?i)panic", "(?m)^lockdep fatal violation"]\n'
    target = run / 'qemu.toml'; target.write_text(text); return target

def capture(command, env, run):
    log = (run / 'console.log').open('wb')
    process = subprocess.Popen(command, cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True)
    start = time.monotonic(); events = []; pending = b''
    selector = selectors.DefaultSelector(); selector.register(process.stdout, selectors.EVENT_READ)
    try:
        while selector.get_map():
            if time.monotonic() - start > 900:
                raise TimeoutError('one diagnostic run exceeded 900 seconds')
            for key, _ in selector.select(timeout=1):
                chunk = os.read(key.fileobj.fileno(), 65536)
                if not chunk:
                    selector.unregister(key.fileobj); continue
                log.write(chunk); log.flush(); pending += chunk
                while b'\n' in pending:
                    line, pending = pending.split(b'\n', 1)
                    clean = line.decode(errors='replace').replace('\r', '')
                    clean = clean.strip()
                    if clean.startswith('MICRO_'):
                        event = dict(host_s=time.monotonic() - start, line=clean)
                        events.append(event)
                        print(run.name, clean, flush=True)
                        write(run / 'events.json', events)
        code = process.wait(timeout=20)
        write(run / 'process.json', dict(returncode=code, elapsed_host_s=time.monotonic() - start))
        return code, events
    finally:
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGTERM)
            try: process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL); process.wait()
        log.close(); selector.close()

def run_one(out, arch, kind, sample, scale, policy, group, label):
    prepared = read(out / 'prepared.json')
    for name, digest in prepared['sources'].items():
        assert base.sha256(ROOT / name) == digest, ('source changed after preparation', name)
    image = Path(prepared['images'][arch]['path'])
    assert image.stat().st_size == prepared['images'][arch]['size'] and image.stat().st_mtime_ns == prepared['images'][arch]['mtime_ns']
    assert base.sha256(Path(prepared['binaries'][arch]['path'])) == prepared['binaries'][arch]['sha256']
    run = out / (label or f'{arch}-{kind}-{policy}-{sample}'); run.mkdir()
    env = os.environ.copy()
    env.update(QEMU_BIN_DIR=str(out / 'qemu-bin'), MICRO_OUTPUT=str(out), MICRO_RUN_DIR=str(run), MICRO_ARCH=arch, MICRO_SYSTEM=kind)
    env['PATH'] = str(out / 'qemu-bin') + os.pathsep + env['PATH']
    busybox = '/bin/busybox' if arch == 'rv64' else '/glibc/busybox'
    taskset = f'{busybox} taskset ' + ('-c 0' if arch == 'rv64' else '1')
    guest = f'''{taskset} /venuos-micro {sample} {scale} {policy} {group}; rc=$?; if [ "$rc" -eq 0 ]; then printf '\\nMICRO_RUN_%s\\n' PASS; else printf '\\nMICRO_RUN_%s:%s\\n' FAIL "$rc"; fi'''
    source = Path(prepared['inputs'][arch][kind]['directory'])
    if kind == 'venuos':
        if arch == 'la64':
            frozen = source / 'assets/la64'
            shutil.copytree(frozen / 'esp', run / 'esp')
            shutil.copyfile(frozen / 'vars-template.fd', run / 'vars.fd')
        qemu_config = config(run, arch, image, guest)
        command = ['cargo', 'xtask', 'starry', 'test', 'qemu', '--build-config', str(CONFIGS[arch]), '--qemu-config', str(qemu_config), '--rootfs', str(image), '--fixed-elf', str(source / 'assets' / arch / 'starryos')]
    else:
        command = [str(ROOT / 'venuos/scripts/run-qemu.sh'), '--arch', arch, '--kernel', 'linux', '--kernel-bin', str(source / 'assets' / arch / 'linux.kernel'), '--image', str(image), '--smp', '12', '--mem', '8G', '--append', 'root=/dev/vda rw console=ttyS0,115200 earlycon init=/bin/sh', '--cmd', 'mount -t proc proc /proc; mount -t sysfs sysfs /sys; ' + guest + f'; {busybox} poweroff -f', '--wait', '10', '--timeout', '600', '--log', str(run / 'serial.log')]
    write(run / 'command.json', dict(command=command, env_overrides={key:env[key] for key in ['QEMU_BIN_DIR','MICRO_OUTPUT','MICRO_RUN_DIR','MICRO_ARCH','MICRO_SYSTEM']}, arch=arch, system=kind, sample=sample, scale=scale, policy=policy, group=group))
    write(out / 'status.json', dict(state='running', run=run.name))
    try:
        with image.open('rb') as stream, cold.residency_probe(stream) as probe:
            cold.cool_private_disk(stream, probe, run)
            code, events = capture(command, env, run)
        assert code == 0, ('launcher failed', code)
        text = '\n'.join(e['line'] for e in events)
        lines = {e['line'] for e in events}
        assert 'MICRO_ALL_PASSED' in lines and 'MICRO_RUN_PASS' in lines
        assert not any(line.startswith(('MICRO_FAIL', 'MICRO_RUN_FAIL')) for line in lines)
        rows = [json.loads(e['line'].split(' ', 1)[1]) for e in events if e['line'].startswith('MICRO_RESULT ')]
        assert len(rows) == (5 if group == 'cpu' else 34), (len(rows), [r['case'] for r in rows])
        assert len({r['case'] for r in rows}) == len(rows)
        assert all(r['sample'] == sample and r['ns'] > 0 and r['operations'] > 0 for r in rows)
        affinity = read(run / 'affinity.json')
        assert affinity['vcpu_cpus'] == list(range(90, 114, 2)) and affinity['emulator_cpus'] == [114, 116]
        assert image.stat().st_mtime_ns == prepared['images'][arch]['mtime_ns']
        write(run / 'results.json', dict(passed=True, arch=arch, system=kind, sample=sample, scale=scale, policy=policy, group=group, rows=rows))
        write(out / 'status.json', dict(state='complete', run=run.name))
        return run
    except BaseException as error:
        write(out / 'status.json', dict(state='failed', run=run.name, error=repr(error)))
        raise

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    sub = parser.add_subparsers(dest='action', required=True); sub.add_parser('prepare')
    run = sub.add_parser('run')
    run.add_argument('--arch', choices=INPUTS, required=True); run.add_argument('--system', choices=['linux','venuos'], required=True)
    run.add_argument('--sample', type=int, default=1); run.add_argument('--scale', type=int, default=1)
    run.add_argument('--policy', choices=['default','nohuge'], default='default'); run.add_argument('--group', choices=['cpu','all'], default='all'); run.add_argument('--label')
    args = parser.parse_args(); out = args.output.resolve()
    if args.action == 'prepare': prepare(out)
    else: run_one(out, args.arch, args.system, args.sample, args.scale, args.policy, args.group, args.label)

if __name__ == '__main__': main()
