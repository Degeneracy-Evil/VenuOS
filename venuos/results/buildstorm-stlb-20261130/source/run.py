#!/usr/bin/env python3
"""Compare BuildStorm with matched LA64 STLBPS builds and unchanged RV64 QEMU."""
import argparse
import copy
import datetime
import importlib.util
import json
import os
from pathlib import Path
import re
import selectors
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import threading
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
spec = importlib.util.spec_from_file_location('cpu_mm', HERE.parent / 'cpu-mm-probes/run.py')
common = importlib.util.module_from_spec(spec)
spec.loader.exec_module(common)
read, write, sha = common.read, common.write, common.base.sha256


def stamp():
    return datetime.datetime.now().astimezone().isoformat()


def prepare(out):
    assert not (out / 'prepared.json').exists()
    old = read(ROOT / 'venuos/logs/translation-recovery-20261130/prepared.json')
    inputs = copy.deepcopy(old['inputs'])
    qemus = {'control': {}, 'fixed': {}}
    for variant in qemus:
        for arch in ['rv64', 'la64']:
            path = (Path('/home/wzy/opt/qemu-10.0.2/bin/qemu-system-riscv64') if arch == 'rv64'
                    else out / f'qemu-{variant}-la64')
            qemus[variant][arch] = dict(path=str(path), sha256=sha(path))
    images = {}
    for arch in ['rv64', 'la64']:
        for system in ['venuos', 'linux']:
            item = inputs[arch][system]
            common.base.verify_kernel_files(Path(item['directory']) / 'assets' / arch,
                                            item['manifest']['assets'][arch])
        asset = inputs[arch]['linux']['manifest']['assets'][arch]
        original = Path(asset['image'])
        assert sha(original) == asset['image_sha256']
        image = out / f'rootfs-{arch}.img'
        assert not image.exists()
        subprocess.run(['cp', '--reflink=auto', '--sparse=always', '--', str(original), str(image)], check=True)
        assert sha(image) == asset['image_sha256']
        images[arch] = dict(path=str(image), sha256=asset['image_sha256'],
                            original=str(original), size=image.stat().st_size, mtime_ns=image.stat().st_mtime_ns)
    wrappers = out / 'qemu-bin'
    wrappers.mkdir()
    for name in ['qemu-system-riscv64', 'qemu-system-loongarch64']:
        (wrappers / name).symlink_to(HERE / 'qemu-wrapper.py')
    sources = [HERE / 'run.py', HERE / 'qemu-wrapper.py', HERE / 'host.py',
               HERE.parent / 'cpu-mm-probes/run.py', HERE.parent / 'cpu-mm-probes/qemu-exec.py']
    sources += [ROOT / 'venuos/scripts' / p for p in
                ['run-qemu.sh', 'qemu_pinning.py', 'buildstorm-baseline.py', 'run-frozen-buildstorm.py']]
    write(out / 'prepared.json', dict(inputs=inputs, qemus=qemus, images=images,
          sources={str(p.relative_to(ROOT)): sha(p) for p in sources},
          rv_firmware_sha256=old['rv_firmware_sha256'], source_commit=subprocess.check_output(
              ['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
          scope='Unmodified official disk bytes, frozen kernels from the preceding four-way probe. '
                'Three pairs per condition; LA64 compares matched local builds differing only in STLBPS helper. '
                'RV64 retains official QEMU and Svvptc on. Twelve vCPUs, 8 GiB, serial cold-cache runs.'))
    print(stamp(), 'PREPARED', flush=True)


def capture(command, env, run, preflight):
    start = time.monotonic()
    events, rows, pending = [], [], b''
    monitor_affinity = os.sched_getaffinity(0)
    previous = None
    with (run / 'console.log').open('wb') as log, (run / 'host.tsv').open('w', buffering=1) as host:
        host.write('elapsed_s\tcpu_percent\trss_bytes\tread_bytes\twrite_bytes\tload1\tload5\tload15\n')
        process = subprocess.Popen(command, cwd=ROOT, env=env, stdout=subprocess.PIPE,
                                   stderr=subprocess.STDOUT, start_new_session=True)
        selector = selectors.DefaultSelector()
        selector.register(process.stdout, selectors.EVENT_READ)
        try:
            while selector.get_map():
                if time.monotonic() - start > (240 if preflight else 7500):
                    raise TimeoutError('benchmark launcher timeout')
                for key, _ in selector.select(timeout=1):
                    chunk = os.read(key.fileobj.fileno(), 65536)
                    if not chunk:
                        selector.unregister(key.fileobj)
                        continue
                    log.write(chunk)
                    log.flush()
                    pending += chunk
                    while b'\n' in pending:
                        line, pending = pending.split(b'\n', 1)
                        line = line.decode(errors='replace').replace('\r', '').strip()
                        if line.startswith(('BUILDSTORM_', 'STLB_')):
                            event = dict(host_s=time.monotonic() - start, line=line)
                            events.append(event)
                            write(run / 'events.json', events)
                            print(run.name, line, flush=True)
                affinity_path = run / 'affinity.json'
                if affinity_path.exists() and (previous is None or time.monotonic() - previous[0] >= 1):
                    affinity = read(affinity_path)
                    os.sched_setaffinity(0, affinity['emulator_cpus'])
                    try:
                        row, previous = common.base.sample(affinity['qemu_pid'], start, previous)
                        rows.append(row)
                        host.write('\t'.join(map(str, row)) + '\n')
                    except (FileNotFoundError, ProcessLookupError):
                        pass
            code = process.wait(timeout=20)
            write(run / 'process.json', dict(returncode=code, elapsed_host_s=time.monotonic()-start))
            return code, events, rows
        finally:
            selector.close()
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
            os.sched_setaffinity(0, monitor_affinity)


def run_one(out, arch, system, variant, sample, preflight=False):
    prepared = read(out / 'prepared.json')
    for path, digest in prepared['sources'].items():
        assert sha(ROOT / path) == digest, path
    run = out / (f'preflight-{variant}-{system}' if preflight else f'{arch}-{variant}-{system}-{sample}')
    run.mkdir()
    info = prepared['images'][arch]
    image = Path(info['path'])
    assert image.stat().st_size == info['size'] and image.stat().st_mtime_ns == info['mtime_ns']
    source = Path(prepared['inputs'][arch][system]['directory'])
    busybox = '/bin/busybox' if arch == 'rv64' else '/glibc/busybox'
    if preflight:
        guest = f"echo STLB_PREFLIGHT_READY; {busybox} sleep 20; printf 'STLB_RUN_%s\\n' PASS"
    else:
        guest = '''/bin/sh /glibc/buildstorm_testcode.sh; rc=$?; echo BUILDSTORM_SCRIPT_EXIT=$rc; if [ "$rc" -eq 0 ]; then printf 'STLB_RUN_%s\\n' PASS; else printf 'STLB_RUN_%s\\n' FAIL; fi'''
    env = os.environ.copy()
    env.update(QEMU_BIN_DIR=str(out/'qemu-bin'), MICRO_OUTPUT=str(out), MICRO_RUN_DIR=str(run),
               MICRO_ARCH=arch, MICRO_SYSTEM=system, STLB_VARIANT=variant)
    env['PATH'] = str(out/'qemu-bin') + os.pathsep + env['PATH']
    if preflight:
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        env.update(STLB_PREFLIGHT='1', STLB_GDB_PORT=str(port))
    if system == 'venuos':
        if arch == 'la64':
            shutil.copytree(source/'assets/la64/esp', run/'esp')
            shutil.copyfile(source/'assets/la64/vars-template.fd', run/'vars.fd')
        config = common.config(run, arch, image, guest)
        config.write_text(config.read_text().replace('timeout = 600', 'timeout = 7200')
                          .replace('MICRO_RUN_PASS', 'STLB_RUN_PASS').replace('MICRO_RUN_FAIL', 'STLB_RUN_FAIL')
                          .replace('"(?i)panic"', '"(?i)panicked at"'))
        command = ['cargo', 'xtask', 'starry', 'test', 'qemu', '--build-config', str(common.CONFIGS[arch]),
                   '--qemu-config', str(config), '--rootfs', str(image), '--fixed-elf', str(source/'assets'/arch/'starryos')]
    else:
        command = [str(ROOT/'venuos/scripts/run-qemu.sh'), '--arch', arch, '--kernel', 'linux',
                   '--kernel-bin', str(source/'assets'/arch/'linux.kernel'), '--image', str(image),
                   '--smp', '12', '--mem', '8G', '--append',
                   'root=/dev/vda rw console=ttyS0,115200 earlycon init=/bin/sh',
                   '--cmd', 'mount -t proc proc /proc; mount -t sysfs sysfs /sys; '+guest+f'; {busybox} poweroff -f',
                   '--wait', '10', '--timeout', '7200', '--log', str(run/'serial.log')]
    write(run/'command.json', dict(command=command, arch=arch, system=system, variant=variant, sample=sample,
                                   preflight=preflight, guest=guest, driver_sha256=sha(Path(__file__))))
    errors = []
    stop = threading.Event()
    def observe():
        try:
            deadline = time.monotonic()+180
            while not stop.wait(.05) and time.monotonic()<deadline:
                path = run/'console.log'
                if path.exists() and '\nSTLB_PREFLIGHT_READY\n' in path.read_text(errors='replace').replace('\r',''):
                    break
            else:
                raise TimeoutError('preflight marker missing')
            affinity = read(run/'affinity.json')
            debug = ROOT/'venuos/logs/svvptc-support-20261129/debug-tools/root'
            config = dict(directory=str(run), qemu=prepared['qemus'][variant]['la64']['path'],
                          pid=affinity['qemu_pid'], expected=14 if system=='linux' and variant=='fixed' else 12)
            write(run/'host-config.json', config)
            debug_env = os.environ.copy()
            debug_env.update(LD_LIBRARY_PATH=str(debug/'usr/lib/x86_64-linux-gnu'), DEBUGINFOD_URLS='')
            cmd = [str(debug/'usr/bin/gdb-multiarch'), '--nx', '--quiet', '--batch',
                   '--data-directory='+str(debug/'usr/share/gdb'), '-ex',
                   'set $config_path = "'+str(run/'host-config.json')+'"', '-x', str(HERE/'host.py')]
            with (run/'host-gdb.log').open('w') as log:
                subprocess.run(cmd, env=debug_env, stdout=log, stderr=subprocess.STDOUT, timeout=30, check=True)
            assert read(run/'host-state.json')['passed']
        except BaseException as error:
            errors.append(repr(error))
    worker = threading.Thread(target=observe) if preflight else None
    if worker:
        worker.start()
    try:
        with image.open('rb') as stream, common.cold.residency_probe(stream) as probe:
            common.cold.cool_private_disk(stream, probe, run)
            code, events, host = capture(command, env, run, preflight)
    finally:
        stop.set()
        if worker:
            worker.join()
    assert not errors, errors
    lines = [e['line'] for e in events]
    assert code == 0 and lines.count('STLB_RUN_PASS') == 1 and 'STLB_RUN_FAIL' not in lines
    affinity = read(run/'affinity.json')
    assert affinity['vcpu_cpus']==list(range(90,114,2)) and affinity['emulator_cpus']==[114,116]
    actual = read(run/'qemu-actual.json')
    assert actual['qemu_sha256']==prepared['qemus'][variant][arch]['sha256']
    assert not set(actual['args']).intersection(('-plugin','-icount'))
    assert ('-gdb' in actual['args'])==preflight
    assert image.stat().st_mtime_ns==info['mtime_ns']
    result = dict(passed=True, arch=arch, system=system, variant=variant, sample=sample, preflight=preflight)
    if not preflight:
        assert lines.count('BUILDSTORM_SCRIPT_EXIT=0')==1
        assert any(line.startswith('BUILDSTORM_TOOLCHAIN ok') for line in lines)
        assert any(line.startswith('BUILDSTORM_MINIBUILD ok') for line in lines)
        matches = [common.base.COMPILE.match(line) for line in lines]
        matches = [m for m in matches if m]
        assert len(matches)==1 and int(matches[0][2])==12 and int(matches[0][3])>=500000
        result.update(elapsed_s=float(matches[0][1]), cores=int(matches[0][2]), bytes=int(matches[0][3]),
                      mean_cpu_percent=statistics.mean(row[1] for row in host[1:]),
                      rss_peak=max(row[2] for row in host))
        judge = ROOT/'venuos/upstream/buildstorm/judge_buildstorm-glibc.py'
        with (run/'judge.txt').open('w') as log:
            subprocess.run(['python3', str(judge), str(run/'console.log')], stdout=log,
                           stderr=subprocess.STDOUT, check=True)
    write(run/'result.json', result)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('action', choices=['prepare','preflight','matrix','resume'])
    args = parser.parse_args()
    out = args.output.resolve()
    if args.action=='prepare':
        prepare(out)
        return
    if args.action=='preflight':
        for variant, system in [('control','linux'),('fixed','linux'),('fixed','venuos')]:
            run_one(out, 'la64', system, variant, 0, True)
        write(out/'preflight.json', dict(passed=True))
        return
    assert read(out/'preflight.json')['passed']
    schedule = []
    for sample in [1,2,3]:
        systems = ['linux','venuos'] if sample%2 else ['venuos','linux']
        variants = ['control','fixed'] if sample%2 else ['fixed','control']
        for variant in variants:
            for system in systems:
                schedule.append(dict(arch='la64', system=system, variant=variant, sample=sample))
        for system in systems:
            schedule.append(dict(arch='rv64', system=system, variant='fixed', sample=sample))
    if args.action=='resume':
        assert read(out/'plan.json')['schedule']==schedule
        rows = read(out/'completed.json')
        for row,item in zip(rows,schedule):
            assert row['passed'] and all(row[k]==v for k,v in item.items())
    else:
        assert not (out/'plan.json').exists()
        write(out/'plan.json', dict(schedule=schedule, started=stamp(), scope=read(out/'prepared.json')['scope']))
        rows = []
    try:
        for item in schedule[len(rows):]:
            write(out/'status.json', dict(state='running', current=item, completed=len(rows), updated=stamp()))
            print(stamp(), 'START', item, flush=True)
            row = run_one(out, **item)
            rows.append(row)
            write(out/'completed.json', rows)
            print(stamp(), 'FINISH', row, flush=True)
        write(out/'status.json', dict(state='complete', completed=len(rows), updated=stamp()))
    except BaseException as error:
        write(out/'status.json', dict(state='failed', completed=len(rows), error=repr(error), updated=stamp()))
        raise


if __name__=='__main__':
    main()
