#!/usr/bin/env python3
"""Compare RV64 adaptive versus fixed fault-around on the existing file-read probe."""

import argparse
import importlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / 'venuos/scripts'))
base = importlib.import_module('buildstorm-baseline')
cold = importlib.import_module('run-frozen-buildstorm')
spec = importlib.util.spec_from_file_location('cpu_mm', HERE.parent / 'cpu-mm-probes/run.py')
micro = importlib.util.module_from_spec(spec)
spec.loader.exec_module(micro)

CONFIG = Path('venuos/configs/build-riscv64-qemu-mprotect-fresh-pte.toml')
FEATURE = 'starry-kernel/venuos-fault-around-adaptive'
CASES = {'dense': 'private_ro', 'sparse': 'private_ro_sparse'}
STAGES = ['map', 'first', 'unmap']
ORDER = [(sample, role) for sample in (1, 2, 3)
         for role in (('base', 'candidate') if sample % 2 else ('candidate', 'base'))]


def check(condition, message):
    if not condition:
        raise ValueError(message)


def prepare_disk(image, output, compiler):
    binary = output / 'probe'
    subprocess.run([compiler, '-O2', '-fno-tree-vectorize', '-fno-builtin-memcpy', '-static',
                    '-std=c11', '-Wall', '-Wextra', '-Werror', HERE / 'probe.c', '-o', binary], check=True)
    disk = output / 'probe.img'
    subprocess.run(['cp', '--reflink=auto', '--sparse=always', '--', image, disk], check=True)
    repair = subprocess.run(['e2fsck', '-fy', disk])
    check(repair.returncode in (0, 1), 'private image recovery failed')
    subprocess.run(['e2fsck', '-fn', disk], check=True)
    # Resolve host filenames relative to output so debugfs supports paths with spaces.
    cmds = 'write probe /venuos-file-read\nset_inode_field /venuos-file-read mode 0100755\n'
    subprocess.run(['debugfs', '-w', '-f', '/dev/stdin', disk], cwd=output, input=cmds, text=True, check=True)
    subprocess.run(['debugfs', '-R', 'dump /venuos-file-read readback', disk], cwd=output, check=True)
    check(base.sha256(output / 'readback') == base.sha256(binary), 'injected probe differs')
    return disk


def build(tree, output, role):
    frozen = output / role
    frozen.mkdir()
    cfg = frozen / 'build.toml'
    normal = (tree / CONFIG).read_text()
    if role == 'candidate':
        normal = normal.replace('features = [', f'features = [\n  "{FEATURE}",', 1)
    features = tomllib.loads(normal)['features']
    check(features.count(FEATURE) == int(role == 'candidate'), 'adaptive feature selection differs')
    cfg.write_text(normal)
    env = dict(os.environ, CARGO_TARGET_DIR=str(tree / 'target'))
    subprocess.run(['cargo', 'xtask', 'starry', 'build', '--config', cfg], cwd=tree, env=env, check=True)
    release = tree / 'target' / base.TARGETS['rv64'][0] / 'release'
    for name in ('starryos', 'starryos.bin', 'starryos.axbt', 'starryos.axks'):
        shutil.copy2(release / name, frozen / name)
    base.pack_symbol_archive(frozen)
    return frozen


def qemu_wrapper():
    args = sys.argv[1:]
    qemu = os.environ['ADAPTIVE_QEMU']
    if '-smp' not in args:
        os.execv(qemu, [qemu, *args])
    source = Path(os.environ['ADAPTIVE_FROZEN'])
    check(args[args.index('-smp') + 1] == '8' and args[args.index('-m') + 1] == '8G', 'VM shape changed')
    check(base.sha256(Path(args[args.index('-kernel') + 1])) == base.sha256(source / 'starryos.bin'),
          'xtask kernel differs from frozen binary')
    args[args.index('-initrd') + 1] = str(source / 'starryos.initramfs.cpio')
    check(any('snapshot=on' in arg and os.environ['ADAPTIVE_DISK'] in arg for arg in args),
          'VM requires the private probe disk in snapshot mode')
    check(not {'-plugin', '-gdb', '-icount'}.intersection(args), 'instrumented measurement')
    run = Path(os.environ['ADAPTIVE_RUN'])
    base.write_json(run / 'qemu-actual.json', [qemu, *args])
    cmd = [sys.executable, str(ROOT / 'venuos/scripts/qemu_pinning.py'), '--vcpus', '8',
           '--node', os.environ['ADAPTIVE_NODE'], '--report', str(run / 'affinity.json'),
           '--', sys.executable, str(HERE.parent / 'cpu-mm-probes/qemu-exec.py'), qemu, *args]
    os.execv(sys.executable, cmd)


def evidence(run, sample, role, events):
    lines = [e['line'] for e in events]
    check(lines.count('MICRO_ALL_PASSED') == lines.count('MICRO_RUN_PASS') == 1 and
          not any(line.startswith(('MICRO_FAIL', 'MICRO_RUN_FAIL')) for line in lines), 'probe failed')
    rows = [json.loads(line.removeprefix('MICRO_RESULT ')) for line in lines if line.startswith('MICRO_RESULT ')]
    check(len(rows) == len({r['case'] for r in rows}) == 29 and
          all(r['sample'] == sample and r['ns'] > 0 for r in rows), 'incomplete phase measurements')
    cache = [json.loads(line.removeprefix('MICRO_CACHE ')) for line in lines if line.startswith('MICRO_CACHE ')]
    by_name = {r['case']: r for r in rows}
    measured = {}
    for case, label in CASES.items():
        residency = {r['stage']: r['resident'] for r in cache if r['variant'] == label and r['total'] == 4096}
        first = by_name[label + '_first']
        check(first['operations'] == (4096 if case == 'dense' else 128) and first['bytes'] == 16 * 1024 * 1024,
              'unexpected touch count or file size')
        check(residency == {'before': 4096, 'after': 4096}, 'file data was not fully resident')
        measured[case] = dict(ns={s: by_name[label + '_' + s]['ns'] for s in STAGES},
                              operations=first['operations'], checksum=first['check'], resident_pages=residency)
    placement = micro.read(run / 'affinity.json')
    check(micro.read(run / 'process.json')['returncode'] == 0 and
          micro.read(run / 'cache-precondition.json')['remaining_bytes'] == 0, 'invalid run conditions')
    return dict(sample=sample, role=role, measurements=measured, vcpu_cpus=placement['vcpu_cpus'],
                emulator_cpus=placement['emulator_cpus'])


def trial(output, tree, frozen, disk, qemu, node, sample, role):
    run = output / f'{role}-{sample}'
    run.mkdir()
    wrapper_bin = output / 'qemu-bin'
    env = dict(os.environ, PATH=str(wrapper_bin) + os.pathsep + os.environ['PATH'],
               QEMU_BIN_DIR=str(wrapper_bin), CARGO_TARGET_DIR=str(tree / 'target'), ADAPTIVE_QEMU=str(qemu),
               ADAPTIVE_DISK=str(disk), ADAPTIVE_NODE=str(node), ADAPTIVE_RUN=str(run), ADAPTIVE_FROZEN=str(frozen))
    shell = (f'/bin/busybox taskset -c 0 /venuos-file-read {sample}; rc=$?; '
             '''if [ "$rc" -eq 0 ]; then printf '\\nMICRO_RUN_%s\\n' PASS; else printf '\\nMICRO_RUN_%s\\n' FAIL; fi''')
    config = micro.config(run, 'rv64', disk, shell)
    text = config.read_text()
    check(text.count('"-smp", "12"') == 1, 'CPU/MM base QEMU config changed')
    config.write_text(text.replace('"-smp", "12"', '"-smp", "8"'))
    cmd = ['env', '-C', str(tree), 'cargo', 'xtask', 'starry', 'test', 'qemu',
           '--build-config', str(frozen / 'build.toml'), '--qemu-config', str(config),
           '--rootfs', str(disk), '--fixed-elf', str(frozen / 'starryos')]
    base.write_json(run / 'command.json', cmd)
    with disk.open('r+b') as stream, cold.residency_probe(stream) as residency:
        cold.cool_private_disk(stream, residency, run)
        rc, events = micro.capture(cmd, env, run)
    check(rc == 0, f'launcher failed, see {run}/console.log')
    return evidence(run, sample, role, events)


def summarize(trials):
    check([(r['sample'], r['role']) for r in trials] == ORDER, 'three interleaved pairs are required')
    totals = {}
    for record in trials:
        check(all(record[k] == trials[0][k] for k in ('vcpu_cpus', 'emulator_cpus')), 'CPU placement changed')
        phases = record['measurements']
        for case in CASES:
            ns = phases[case]['ns']
            check(set(ns) == set(STAGES) and all(n > 0 for n in ns.values()), 'invalid stage times')
            check(phases[case]['checksum'] == trials[0]['measurements'][case]['checksum'], 'checksum differs')
        totals.setdefault(record['sample'], {})[record['role']] = {
            case: sum(phases[case]['ns'].values()) for case in CASES}
    pairs = []
    for sample, pair in totals.items():
        ratios = {case: pair['candidate'][case] / pair['base'][case] for case in CASES}
        pairs.append(dict(sample=sample, totals_ns=pair, candidate_over_base=ratios))
    median = {case: statistics.median(p['candidate_over_base'][case] for p in pairs) for case in CASES}
    return dict(pairs=pairs, median_ratio=median, eligible=median['sparse'] <= 0.50 and median['dense'] <= 1.05,
                thresholds={'sparse': 0.50, 'dense': 1.05}, stages=STAGES)


def run(args):
    trees = {'base': args.base_tree.resolve(), 'candidate': args.candidate_tree.resolve()}
    configs = [tomllib.loads((t / CONFIG).read_text()) for t in trees.values()]
    check(configs[0] == configs[1] and FEATURE not in configs[0]['features'], 'baseline configs must agree')
    output = args.output.resolve()
    output.mkdir(parents=True)
    wrapper_bin = output / 'qemu-bin'
    wrapper_bin.mkdir()
    (wrapper_bin / 'qemu-system-riscv64').symlink_to(Path(__file__).resolve())
    for key in list(os.environ):
        if key.lower().endswith('_proxy'):
            del os.environ[key]
    os.environ.update(CARGO_HTTP_PROXY='', NO_PROXY='*', no_proxy='*')
    disk = prepare_disk(args.image.resolve(), output, args.cc)
    kernels = {role: build(tree, output, role) for role, tree in trees.items()}
    inputs = dict(official_image_sha256=base.sha256(args.image), probe_sha256=base.sha256(output / 'probe'),
                  qemu_sha256=base.sha256(args.qemu), kernel_sha256={k: base.sha256(v / 'starryos.bin')
                                                                  for k, v in kernels.items()})
    base.write_json(output / 'inputs.json', inputs)
    trials = []
    for sample, role in ORDER:
        trials.append(trial(output, trees[role], kernels[role], disk, args.qemu.resolve(), args.node, sample, role))
        base.write_json(output / 'trials.json', trials)
    result = summarize(trials)
    base.write_json(output / 'summary.json', result)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='action', required=True)
    measure = sub.add_parser('run', help='build, freeze and compare six serial RV64 VMs', description=(
        'Source venuos/env.sh first and put rust-objcopy on PATH. The base tree supplies the fresh-PTE '
        'config. The candidate tree must also implement ' + FEATURE + '. Both trees may be the same checkout. '
        'For the archived 2026-12-02 comparison, start both trees at the commit in '
        'venuos/results/fault-around-adaptive-20261202/inputs.json and decompress the adjacent candidate.patch.gz '
        'into git apply in the candidate tree.'))
    measure.add_argument('--base-tree', type=Path, default=ROOT)
    measure.add_argument('--candidate-tree', type=Path, default=ROOT)
    measure.add_argument('--image', required=True, type=Path, help='official RV64 EXT4 image (read-only source)')
    measure.add_argument('--qemu', required=True, type=Path, help='official qemu-system-riscv64 executable')
    measure.add_argument('--cc', default='riscv64-linux-musl-gcc')
    measure.add_argument('--node', required=True, type=int, help='host NUMA node for the same 8 vCPUs and emulator')
    measure.add_argument('--output', required=True, type=Path, help='new directory for assets, raw output and summary')
    report = sub.add_parser('summary', help='recompute the ratios from recorded trials without a VM')
    report.add_argument('trials', type=Path)
    args = parser.parse_args()
    result = summarize(micro.read(args.trials)) if args.action == 'summary' else run(args)
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    if Path(sys.argv[0]).name == 'qemu-system-riscv64':
        qemu_wrapper()
    else:
        main()
