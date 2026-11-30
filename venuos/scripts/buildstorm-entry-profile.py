#!/usr/bin/env python3
"""Build an API-v4 entry counter and preserve emitted-function symbol tables."""

from collections import Counter
import importlib
import json
from pathlib import Path
import re
import shlex
import subprocess

timer = importlib.import_module('buildstorm-timer-experiment')
ROOT, LLVM = timer.ROOT, timer.LLVM
PROBE = ROOT / 'venuos/probes/function-entries'


def symbols(elf):
    # STT_FUNC distinguishes real entry points from labels inside assembly.
    valid = set()
    with subprocess.Popen(['readelf', '-Ws', '--wide', elf], stdout=subprocess.PIPE, text=True) as table:
        for line in table.stdout:
            if m := re.match(r'^\s*\d+:\s+([0-9a-f]+)\s+\d+\s+FUNC\s', line):
                valid.add(int(m[1], 16))
        if table.wait():
            raise ValueError('ELF function-table extraction failed')
    found = {}
    with subprocess.Popen([LLVM / 'llvm-nm', '-n', '-S', '-C', '--defined-only', elf],
                          stdout=subprocess.PIPE, text=True) as listing:
        for line in listing.stdout:
            fields = line.split(maxsplit=3)
            if len(fields) != 4 or fields[2] not in 'TtWw':
                continue
            address, size = int(fields[0], 16), int(fields[1], 16)
            if address not in valid or not size:
                continue
            item = dict(address=address, size=size, name=fields[3].rstrip('\n'))
            if address not in found or size > found[address]['size']:
                found[address] = item
        if listing.wait():
            raise ValueError('ELF symbol demangling failed')
    return [dict(id=i, **row) for i, row in enumerate(sorted(found.values(), key=lambda r: r['address']))]


def build_plugin(output):
    flags = shlex.split(subprocess.check_output(['pkg-config', '--cflags', '--libs', 'glib-2.0'], text=True))
    plugin = output / 'function-entries.so'
    timer.command(['cc', '-O2', '-std=c11', '-Wall', '-Wextra', '-Werror', '-fPIC', '-shared',
                   '-I' + str(timer.QEMU_SOURCE / 'include/qemu'), PROBE / 'plugin.c', '-o', plugin, *flags])
    return plugin


def save_symbols(output, elf):
    rows = symbols(elf)
    if not rows:
        raise ValueError('no emitted ELF functions')
    timer.base.write_json(output / 'functions.json', rows)
    (output / 'function-sites.tsv').write_text(''.join(f"{r['address']:x}\t{r['size']:x}\n" for r in rows))
    return rows


def prepare(output, elf, arch):
    rows = save_symbols(output, elf)
    plugin = build_plugin(output)
    original = ROOT / f'venuos/logs/timer-sstc-20261127/counting/{arch}-1/probe'
    words = {kind: int.from_bytes((original / f'{kind}.text').read_bytes()[:4], 'little') for kind in ['begin', 'end']}
    timer.base.write_json(output / 'entry-inputs.json', dict(functions=len(rows),
        source_sha256={str(p.relative_to(ROOT)): timer.base.sha256(p) for p in PROBE.iterdir() if p.is_file()},
        plugin_sha256=timer.base.sha256(plugin), symbols_sha256=timer.base.sha256(output / 'functions.json'),
        sites_sha256=timer.base.sha256(output / 'function-sites.tsv'),
        definition='Entry executions of emitted STT_FUNC symbols; callers are owners of RA-1; no inlined-call counts.'))
    return ['-plugin', ','.join([str(plugin), 'sites=' + str(output / 'function-sites.tsv'),
        *[f'{k}={v:x}' for k, v in words.items()], 'out=' + str(output / 'entries.json')])]


def aggregate(directory):
    rows = json.loads((directory / 'functions.json').read_text())
    data = json.loads((directory / 'entries.json').read_text())
    if not data['started'] or not data['stopped']:
        raise ValueError('incomplete entry counter window')
    counts, edges = Counter(), Counter()
    for cpu in data['cpus']:
        entries = dict(cpu['entries'])
        incoming = Counter()
        for callee, caller, calls in cpu['edges']:
            incoming[callee] += calls
            edges[callee, caller] += calls
        if entries != dict(incoming):
            raise ValueError('per-CPU entry/edge counts do not reconcile')
        counts.update(entries)
    return rows, data, counts, edges


def calibrate(output):
    output.mkdir(parents=True)
    compiler = Path.home() / 'opt/riscv64-linux-musl-cross/bin/riscv64-linux-musl-gcc'
    elf = output / 'calibration.elf'
    timer.command([compiler, '-nostdlib', '-static', '-no-pie', '-Wl,-Ttext=0x80000000,-e,_start,--build-id=none',
                   PROBE / 'calibration.S', '-o', elf])
    rows = save_symbols(output, elf)
    plugin = build_plugin(output)
    names = {r['name']: r['id'] for r in rows}
    raw = subprocess.check_output([LLVM / 'llvm-nm', '-n', elf], text=True)
    labels = {fields[2]: int(fields[0], 16) for line in raw.splitlines() if len(fields := line.split()) == 3}
    command = [Path.home() / 'opt/qemu-10.0.2/bin/qemu-system-riscv64', '-machine', 'virt', '-cpu', 'rv64',
               '-bios', 'none', '-m', '128M', '-smp', '1', '-nographic', '-monitor', 'none', '-serial', 'none',
               '-kernel', elf, '-plugin', f'{plugin},sites={output}/function-sites.tsv,begin=5a100013,end=5a200013,'
               f'begin_pc={labels["count_begin"]:x},end_pc={labels["count_end"]:x},out={output}/entries.json']
    with (output / 'qemu.log').open('w') as log:
        subprocess.run(list(map(str, command)), stdout=log, stderr=subprocess.STDOUT, timeout=30, check=True)
    _, data, counts, edges = aggregate(output)
    expected = {'test_outer': 10000, 'test_nested': 10000, 'test_leaf': 30000}
    for name, calls in expected.items():
        if counts[names[name]] != calls:
            raise ValueError(f'wrong real QEMU entry count for {name}: {counts[names[name]]}')
    if edges[names['test_leaf'], names['test_outer']] != 20000 or edges[names['test_leaf'], names['test_nested']] != 10000:
        raise ValueError('wrong real QEMU caller-edge counts')
    timer.base.write_json(output / 'validation.json', dict(passed=True, expected=expected,
        observed={r['name']: counts[r['id']] for r in rows}, qemu_argv=list(map(str, command)),
        window_s=data['host_window_s'], plugin_sha256=timer.base.sha256(plugin)))
    print('PASS: real QEMU entries and caller edges match 10,000 outer / 10,000 nested / 30,000 leaf calls')


if __name__ == '__main__':
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--calibrate', type=Path, required=True)
    calibrate(parser.parse_args().calibrate.resolve())
