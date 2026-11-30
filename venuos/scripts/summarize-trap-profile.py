#!/usr/bin/env python3
"""Inspect frozen trap-chain samples and instruction addresses without rerunning QEMU."""

import argparse
from collections import Counter, defaultdict
import importlib
import json
from pathlib import Path
import subprocess

analysis = importlib.import_module('analyze-buildstorm-flame')
base, ROOT, LLVM = analysis.base, analysis.ROOT, analysis.LLVM


def summarize(root, arch, disassembly):
    stacks, entries = root / 'stacks' / arch, root / 'entries' / arch
    rows, events, calls, edges = analysis.entry.aggregate(entries)
    run = stacks / f'{arch}-1'
    window = json.loads((run / 'window.json').read_text())
    elf = stacks / 'assets' / arch / 'starryos'
    lookup = analysis.index_functions(rows)
    wanted = dict(
        handler='riscv_trap_handler' if arch == 'rv64' else 'loongarch64_trap_handler',
        irq='ax_hal::irq::handle_trap_irq',
        timer='ax_runtime::clock_event_runtime::timer_irq_handler',
        ipi='ax_runtime::ipi_delivery::irq_handler',
        park='ax_task::thread::current::park::on_clock_event',
        wake='<ax_task::sched::system::task_system::model::TaskSystem>::activate_waking_thread_locked',
        syscall='starry_kernel::syscall::handle_syscall',
    )
    ids = {key: next(row['id'] for row in rows if row['name'] == name) for key, name in wanted.items()}
    copies = {r['id'] for r in rows if r['name'] in ('memcpy', 'compiler_builtins::mem::memcpy')}
    self_pc = defaultdict(Counter)
    inclusive, chain_leaves, chain_child, copy_return_sites = Counter(), Counter(), Counter(), Counter()
    raw = selected = 0
    for timestamp, cpu, trace in analysis.records(run / 'qperf.bin'):
        raw += 1
        if not window['start_sec'] <= timestamp < window['stop_sec']:
            continue
        selected += 1
        frames = [lookup(pc if i == 0 else pc - 1) for i, pc in enumerate(trace)]
        for key, symbol in ids.items():
            if symbol in frames:
                inclusive[key] += 1
            if frames[0] == symbol:
                self_pc[key][trace[0]] += 1
        if ids['handler'] in frames:
            chain_leaves[frames[0]] += 1
            i = frames.index(ids['handler'])
            chain_child[frames[i-1] if i else '[self]'] += 1
            if ids['timer'] in frames:
                inclusive['handler_and_timer'] += 1
            if ids['ipi'] in frames:
                inclusive['handler_and_ipi'] += 1
        if frames[0] in copies and len(trace) > 1:
            copy_return_sites[trace[1]] += 1
    prior = json.loads((ROOT / 'venuos/results/flame-20261128' / arch / 'summary.json').read_text())
    assert raw == prior['sampling']['raw_records'] and selected == prior['sampling']['timed_records']
    assert sum(chain_leaves.values()) == inclusive['handler']
    def name(symbol):
        return rows[symbol]['name'] if isinstance(symbol, int) else symbol
    symbols = {}
    for key, symbol in ids.items():
        row = rows[symbol]
        symbols[key] = dict(function=row['name'], address=f"0x{row['address']:x}", size=row['size'],
            entries=calls[symbol], self_samples=sum(self_pc[key].values()),
            inclusive_samples=inclusive[key], inclusive_percent=100*inclusive[key]/selected,
            self_percent=100*sum(self_pc[key].values())/selected,
            top_self_pcs=[dict(pc=f'0x{pc:x}',samples=n) for pc,n in self_pc[key].most_common(8)])
        if key in ('handler', 'irq', 'timer', 'park', 'wake'):
            target = disassembly / f'{arch}-{key}.txt'
            with target.open('w') as output:
                subprocess.run([LLVM/'llvm-objdump','-d','--no-show-raw-insn',
                    f"--start-address={row['address']}",f"--stop-address={row['address']+row['size']}",elf],
                    stdout=output,check=True)
    sites = []
    for pc, n in copy_return_sites.most_common():
        caller = lookup(pc - 1)
        if caller not in (ids['park'], ids['wake']):
            continue
        sites.append(dict(return_pc=f'0x{pc:x}',caller=name(caller),samples=n))
    return dict(arch=arch, raw_records=raw, timed_records=selected, symbols=symbols,
        kernel_trap_chain=dict(timer_samples=inclusive['handler_and_timer'],
            ipi_samples=inclusive['handler_and_ipi'],
            direct_children=[dict(function=name(f),samples=n) for f,n in chain_child.most_common()],
            top_leaves=[dict(function=name(f),samples=n) for f,n in chain_leaves.most_common(15)]),
        sampled_copy_return_sites=sites[:20],
        input_sha256={str(p):base.sha256(p) for p in (
            elf, run/'qperf.bin', run/'window.json',
            entries/'entries.json', entries/'functions.json')},
        scope='Existing kernel-gated TB samples and independent machine-entry counts; no per-event latency inferred.')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--profiles',type=Path,default=ROOT/'venuos/logs/flame-20261128')
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--disassembly',type=Path,required=True)
    args=parser.parse_args()
    args.disassembly.mkdir(parents=True,exist_ok=True)
    result={arch:summarize(args.profiles.resolve(),arch,args.disassembly.resolve()) for arch in ('rv64','la64')}
    result['analysis_source_sha256']=base.sha256(Path(__file__))
    base.write_json(args.output,result)


if __name__=='__main__':main()
