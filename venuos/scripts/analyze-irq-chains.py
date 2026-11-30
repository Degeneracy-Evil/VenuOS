#!/usr/bin/env python3
"""Partition frozen kernel stack samples by IRQ paths and inspect timing boundaries."""
import argparse
from collections import Counter
import importlib
import json
from pathlib import Path
import re

analysis = importlib.import_module('analyze-buildstorm-flame')
ROOT = analysis.ROOT
TARGETS = {
    'timer': 'ax_runtime::clock_event_runtime::timer_irq_handler',
    'clock': 'ax_task::thread::current::park::on_clock_event',
    'wake': '<ax_task::sched::system::task_system::model::TaskSystem>::activate_waking_thread_locked',
    'deadline': '<ax_task::sched::system::cpu::local::CpuLocal>::update_scheduler_deadline_publication_in_base',
    'charge': '<ax_task::sched::system::task_system::model::TaskSystem>::charge_current_until_with_clock',
}


def summarize(profiles, arch):
    rows = json.loads((profiles/'entries'/arch/'functions.json').read_text())
    lookup = analysis.index_functions(rows)
    ids = {key:next((r['id'] for r in rows if r['name']==name), None) for key,name in TARGETS.items()}
    assert ids['timer'] is not None and ids['clock'] is not None
    run = profiles/'stacks'/arch/f'{arch}-1'
    window = json.loads((run/'window.json').read_text())
    total = selected = 0
    paths, leaves, children, inclusive = Counter(), Counter(), Counter(), Counter()
    leaf_pcs = {key:Counter() for key in ('timer','clock','wake')}
    for stamp,cpu,trace in analysis.records(run/'qperf.bin'):
        if not window['start_sec']<=stamp<window['stop_sec']:
            continue
        total += 1
        frames = [lookup(pc if i==0 else pc-1) for i,pc in enumerate(trace)]
        if ids['timer'] not in frames:
            continue
        selected += 1
        i=frames.index(ids['timer'])
        path=tuple(reversed(frames[:i+1]))
        paths[path]+=1
        leaves[frames[0]]+=1
        for key,pcs in leaf_pcs.items():
            if frames[0]==ids[key]:pcs[trace[0]]+=1
        children[path[1] if len(path)>1 else '[self]']+=1
        for f in set(path):inclusive[f]+=1
    prior=json.loads((ROOT/'venuos/results/flame-20261128'/arch/'summary.json').read_text())
    assert total==prior['sampling']['timed_records'] and selected==sum(paths.values())
    def name(symbol):return rows[symbol]['name'] if isinstance(symbol,int) else symbol
    targets={key:dict(rows[symbol]) for key,symbol in ids.items() if symbol is not None}
    for row in targets.values():row.update(returns=[],external_jumps=[])
    ordered=sorted(targets.values(),key=lambda r:r['address'])
    with (profiles/'entries'/arch/'disassembly.txt').open() as stream:
        for line in stream:
            match=re.match(r'^\s*([0-9a-f]+):\s+(\S+)(.*)',line)
            if not match:continue
            pc,mnemonic,operands=int(match[1],16),match[2],match[3].strip()
            owner=next((r for r in ordered if r['address']<=pc<r['address']+r['size']),None)
            if owner is None:continue
            is_ret=(mnemonic=='ret' or (arch=='la64' and mnemonic=='jirl' and operands in ('$zero, $ra, 0','$r0, $r1, 0')))
            if is_ret:owner['returns'].append(hex(pc))
            if mnemonic in ('j','jr','tail','b') and not is_ret:
                destination=re.match(r'0x([0-9a-f]+)',operands)
                relative=re.match(r'(-?[0-9]+)(?:\s|$)',operands) if arch=='la64' else None
                target=int(destination[1],16) if destination else pc+int(relative[1]) if relative else None
                if target is None or not owner['address']<=target<owner['address']+owner['size']:
                    owner['external_jumps'].append(dict(pc=hex(pc),assembly=f'{mnemonic} {operands}'))
    return dict(total_kernel_samples=total,timer_samples=selected,
        timer_percent=100*selected/total,
        children=[dict(function=name(f),samples=n,percent=100*n/selected) for f,n in children.most_common()],
        leaves=[dict(function=name(f),samples=n,percent=100*n/selected) for f,n in leaves.most_common(25)],
        nodes=[dict(function=name(f),samples=n,percent=100*n/selected) for f,n in inclusive.most_common(30)],
        paths=[dict(path=[name(f) for f in p],samples=n) for p,n in paths.most_common(30)],
        timing_candidates=targets,
        leaf_pcs={key:[dict(pc=hex(pc),samples=n) for pc,n in pcs.most_common(20)] for key,pcs in leaf_pcs.items()},
        interpretation='Global host-time kernel-gated samples; path weights are not cumulative CPU time or per-event latency.')


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--profiles',type=Path,default=ROOT/'venuos/logs/flame-20261128')
    parser.add_argument('--output',type=Path,required=True)
    args=parser.parse_args()
    result={arch:summarize(args.profiles,arch) for arch in ('rv64','la64')}
    result['source_sha256']=analysis.base.sha256(Path(__file__))
    analysis.base.write_json(args.output,result)


if __name__=='__main__':main()
