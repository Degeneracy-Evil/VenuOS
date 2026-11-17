#!/usr/bin/env python3
"""Launch MTTCG with one vCPU per host core and separate emulator cores."""

import argparse
from contextlib import ExitStack
from dataclasses import dataclass
import fcntl
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time


@dataclass(frozen=True)
class Core:
    socket: int
    index: int
    node: int
    siblings: frozenset[int]


def cpu_list(value):
    cpus = set()
    for part in value.strip().split(','):
        if not part:
            continue
        bounds = part.split('-')
        if len(bounds) == 1:
            cpus.add(int(part))
        elif len(bounds) == 2 and int(bounds[0]) <= int(bounds[1]):
            cpus.update(range(int(bounds[0]), int(bounds[1]) + 1))
        else:
            raise ValueError(f'invalid CPU list: {value}')
    if any(cpu < 0 for cpu in cpus):
        raise ValueError('CPU numbers must be nonnegative')
    return cpus


def host_cores():
    allowed = os.sched_getaffinity(0)
    cores = {}
    for cpu in sorted(allowed):
        path = Path(f'/sys/devices/system/cpu/cpu{cpu}')
        topology = path / 'topology'
        siblings = frozenset(cpu_list((topology / 'thread_siblings_list').read_text()))
        # A sibling outside our cpuset cannot be reserved by this launcher.
        if not siblings <= allowed:
            continue
        package = int((topology / 'physical_package_id').read_text())
        index = int((topology / 'core_id').read_text())
        nodes = list(path.glob('node[0-9]*'))
        if len(nodes) != 1:
            raise RuntimeError(f'cannot determine one NUMA node for CPU {cpu}')
        cores[package, index] = Core(package, index, int(nodes[0].name[4:]), siblings)
    return sorted(cores.values(), key=lambda core: (core.node, core.socket, core.index))


def existing_qemu_cpus():
    """Conservatively avoid even uncooperative, already running QEMU pools."""
    busy = set()
    for process in Path('/proc').iterdir():
        if not process.name.isdigit():
            continue
        try:
            if not (process / 'comm').read_text().startswith('qemu-system-'):
                continue
            for thread in (process / 'task').iterdir():
                try:
                    busy.update(os.sched_getaffinity(int(thread.name)))
                except ProcessLookupError:
                    pass
        except (FileNotFoundError, ProcessLookupError):
            continue
    return busy


def reserve_cores(cores, count, node, excluded, lock_dir, stack):
    """Hold whole-core leases until the owning QEMU has exited."""
    lock_dir.mkdir(parents=True, exist_ok=True)
    nodes = sorted({core.node for core in cores}) if node is None else [node]
    for candidate_node in nodes:
        with ExitStack() as candidate:
            selected = []
            for core in cores:
                if core.node != candidate_node or core.siblings & excluded:
                    continue
                lease = candidate.enter_context((lock_dir / f'{core.socket}-{core.index}.lock').open('a'))
                try:
                    fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    continue
                selected.append(core)
                if len(selected) == count:
                    stack.enter_context(candidate.pop_all())
                    return selected
    raise RuntimeError(f'need {count} free, fully allowed physical cores on one NUMA node')


class Qmp:
    def __init__(self, path, process, timeout=30):
        self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.socket.settimeout(timeout)
        deadline = time.monotonic() + timeout
        try:
            while True:
                try:
                    self.socket.connect(str(path))
                    break
                except (FileNotFoundError, ConnectionRefusedError):
                    if process.poll() is not None:
                        raise RuntimeError(f'QEMU exited during startup: {process.returncode}')
                    if time.monotonic() >= deadline:
                        raise TimeoutError('QMP startup timed out')
                    time.sleep(0.02)
            self.stream = self.socket.makefile('rwb')
            if 'QMP' not in self.read():
                raise RuntimeError('missing QMP greeting')
            self.command('qmp_capabilities')
        except BaseException:
            self.close()
            raise

    def close(self):
        if hasattr(self, 'stream'):
            self.stream.close()
        self.socket.close()

    def read(self):
        line = self.stream.readline()
        if not line:
            raise RuntimeError('QMP connection closed')
        return json.loads(line)

    def command(self, name):
        self.stream.write(json.dumps({'execute': name, 'id': name}).encode() + b'\n')
        self.stream.flush()
        while True:
            response = self.read()
            if response.get('id') != name:
                continue
            if 'error' in response:
                raise RuntimeError(f'QMP {name}: {response["error"]}')
            return response['return']


def pin_threads(pid, mapping, housekeeping):
    observed = []
    for thread in sorted(Path(f'/proc/{pid}/task').iterdir(), key=lambda path: int(path.name)):
        tid = int(thread.name)
        expected = {mapping[tid]} if tid in mapping else housekeeping
        try:
            if os.sched_getaffinity(tid) != expected:
                os.sched_setaffinity(tid, expected)
            actual = os.sched_getaffinity(tid)
            if actual != expected:
                raise RuntimeError(f'affinity mismatch for thread {tid}: {actual} != {expected}')
            observed.append({'tid': tid, 'role': 'vcpu' if tid in mapping else 'emulator',
                             'cpus': sorted(actual)})
        except ProcessLookupError:
            if tid in mapping:
                raise RuntimeError(f'vCPU thread {tid} disappeared') from None
    if set(mapping) - {thread['tid'] for thread in observed}:
        raise RuntimeError('not all vCPU threads were found')
    return observed


def write_report(path, report):
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix('.tmp')
    temporary.write_text(json.dumps(report, indent=2) + '\n')
    temporary.replace(path)


def stop_child(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def launch(args):
    if args.command and args.command[0] == '--':
        args.command = args.command[1:]
    if not args.command or args.vcpus < 1 or args.housekeeping < 1:
        raise ValueError('provide a QEMU command and positive CPU counts')
    if any(option in args.command for option in ('-S', '-qmp', '-accel', '-icount', '-daemonize')):
        raise ValueError('launcher owns -S/-qmp/-accel; icount and daemon mode are unsupported')
    if args.report.exists():
        raise ValueError(f'report already exists: {args.report}')
    original_affinity = os.sched_getaffinity(0)
    with ExitStack() as resources:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        owner = resources.enter_context(args.report.with_suffix('.lock').open('a'))
        try:
            fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise RuntimeError(f'report belongs to another launcher: {args.report}') from None
        if args.report.exists():
            raise ValueError(f'report already exists: {args.report}')
        cores = reserve_cores(host_cores(), args.vcpus + args.housekeeping, args.node,
                              args.exclude_cpus | existing_qemu_cpus(), args.lock_dir, resources)
        cpus = [min(core.siblings) for core in cores]
        housekeeping = set(cpus[args.vcpus:])
        os.sched_setaffinity(0, housekeeping)
        resources.callback(os.sched_setaffinity, 0, original_affinity)
        monitor_dir = resources.enter_context(tempfile.TemporaryDirectory(prefix='venuos-qmp-'))
        command = [*args.command, '-accel', 'tcg,thread=multi', '-S',
                   '-qmp', f'unix:{monitor_dir}/qmp,server=on,wait=off']
        process = subprocess.Popen(command)
        resources.callback(stop_child, process)
        report = {'state': 'starting', 'qemu_pid': process.pid, 'launcher_pid': os.getpid(),
                  'node': cores[0].node, 'vcpu_cpus': cpus[:args.vcpus],
                  'emulator_cpus': sorted(housekeeping),
                  'reserved_cpus': sorted(set().union(*(core.siblings for core in cores))),
                  'cores': [{'socket': core.socket, 'core': core.index, 'node': core.node,
                             'siblings': sorted(core.siblings)} for core in cores],
                  'command': command, 'memory_policy': 'host default; NUMA memory binding not enforced'}
        stopping = None

        def forward(signum, _frame):
            nonlocal stopping
            if stopping is None:
                stopping = time.monotonic()
            if process.poll() is None:
                process.send_signal(signum)
        for signum in (signal.SIGINT, signal.SIGTERM):
            previous = signal.signal(signum, forward)
            resources.callback(signal.signal, signum, previous)
        try:
            qmp = Qmp(Path(monitor_dir) / 'qmp', process)
            resources.callback(qmp.close)
            vcpus = sorted(qmp.command('query-cpus-fast'), key=lambda cpu: cpu['cpu-index'])
            if [cpu['cpu-index'] for cpu in vcpus] != list(range(args.vcpus)):
                raise RuntimeError('QMP vCPU count/index differs from --vcpus')
            tids = [cpu['thread-id'] for cpu in vcpus]
            if len(set(tids)) != args.vcpus or process.pid in tids:
                raise RuntimeError('expected distinct MTTCG vCPU threads')
            mapping = dict(zip(tids, cpus[:args.vcpus]))
            report['vcpus'] = [{'index': cpu['cpu-index'], 'tid': cpu['thread-id'],
                                'host_cpu': mapping[cpu['thread-id']]} for cpu in vcpus]
            report['threads'] = pin_threads(process.pid, mapping, housekeeping)
            report['state'] = 'pinned'
            write_report(args.report, report)
            qmp.command('cont')
            print(f'qemu-pinning: pid={process.pid} node={cores[0].node} vcpus={cpus[:args.vcpus]} '
                  f'emulator={sorted(housekeeping)}', file=sys.stderr, flush=True)
            while process.poll() is None:
                if stopping is not None and time.monotonic() - stopping >= 5:
                    process.kill()
                try:
                    process.wait(timeout=0.5)
                except subprocess.TimeoutExpired:
                    if stopping is not None:
                        continue
                    # New helper threads can inherit a vCPU's affinity. Move them
                    # back to housekeeping CPUs; keep verifying existing vCPUs.
                    try:
                        pin_threads(process.pid, mapping, housekeeping)
                    except (FileNotFoundError, ProcessLookupError, RuntimeError) as error:
                        # QEMU tears down vCPU threads just before its main
                        # thread exits. Accept that only if it really exits.
                        try:
                            process.wait(timeout=0.5)
                        except subprocess.TimeoutExpired:
                            raise RuntimeError(f'thread-affinity verification failed: {error}') from error
            report.update(state='exited', returncode=process.returncode)
            write_report(args.report, report)
            return process.returncode if process.returncode >= 0 else 128 - process.returncode
        except BaseException as error:
            report.update(state='failed', error=str(error))
            write_report(args.report, report)
            raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--vcpus', type=int, required=True)
    parser.add_argument('--housekeeping', type=int, default=2)
    parser.add_argument('--node', type=int)
    parser.add_argument('--exclude-cpus', type=cpu_list, default=set())
    parser.add_argument('--lock-dir', type=Path,
                        default=Path.home() / '.cache/venuos/cpu-core-locks')
    parser.add_argument('--report', type=Path, required=True)
    parser.add_argument('command', nargs=argparse.REMAINDER)
    args = parser.parse_args()
    try:
        return launch(args)
    except (OSError, ValueError, RuntimeError) as error:
        print(f'qemu-pinning: {error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    raise SystemExit(main())
