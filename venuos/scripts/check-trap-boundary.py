#!/usr/bin/env python3
"""Verify scope conservation and suspension with actual RISC-V coroutines."""
import argparse
import importlib
import json
from pathlib import Path
import subprocess

probe = importlib.import_module('prepare-trap-boundary')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--plugin', type=Path, required=True)
    parser.add_argument('--tail', action='store_true')
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    elf = output/'calibration.elf'
    fixture = probe.ROOT/'venuos/probes/trap-boundary/calibration.S'
    if args.tail:
        source = fixture.read_text().replace('    ret\n.size test_preempt', '    tail test_cleanup\n.size test_preempt')
        source += '\n.section .text\ntest_cleanup:\n    ret\n'
        fixture = output/'tail.S'
        fixture.write_text(source)
    subprocess.run([Path.home()/'opt/riscv64-linux-musl-cross/bin/riscv64-linux-musl-gcc',
        '-nostdlib', '-static', '-no-pie', '-Wl,-Ttext=0x80000000,-e,_start,--build-id=none',
        fixture, '-o', elf], check=True)
    listing = subprocess.check_output([probe.LLVM/'llvm-nm', '-n', elf], text=True)
    symbols = {s[2]: int(s[0], 16) for line in listing.splitlines()
               if len(s := line.split()) == 3}
    listing = subprocess.check_output([probe.LLVM/'llvm-objdump', '-d', '--no-show-raw-insn', elf], text=True)
    instructions = probe.instructions(listing)
    sites = []
    for fn, name in ((0, 'test_other'), (1, 'test_irq'), (3, 'test_preempt')):
        start = symbols[name]
        end = min(value for value in symbols.values() if value > start)
        returns = [pc for pc, op, _ in instructions if start <= pc < end and op == 'ret']
        sites.append((0, fn, start))
        if args.tail and fn == 3:
            continuation, = [instructions[i+1][0] for i, (_, _, operands) in enumerate(instructions[:-1])
                             if '<test_preempt>' in operands]
            sites.append((12, fn, continuation))
        else:
            ret, = returns
            sites.append((1, fn, ret))
    sites += [(9, 0, symbols['context_switch_raw']), (10, 0, symbols['switch_return']),
              (11, 0, symbols['after_end'])]
    (output/'sites.tsv').write_text(''.join(f'{event} {fn} {pc:x}\n' for event, fn, pc in sites))
    plugin = (f'{args.plugin.resolve()},sites={output}/sites.tsv,out={output}/raw.json,'
              f'begin=5a100013,end=5a200013,begin_pc={symbols["count_begin"]:x},end_pc={symbols["count_end"]:x}')
    subprocess.run([Path.home()/'opt/qemu-10.0.2/bin/qemu-system-riscv64',
        '-machine', 'virt', '-cpu', 'rv64', '-bios', 'none', '-m', '128M', '-smp', '1',
        '-nographic', '-monitor', 'none', '-serial', 'none', '-kernel', elf,
        '-plugin', plugin], check=True, timeout=60)
    raw = json.loads((output/'raw.json').read_text())
    data = probe.aggregate(raw)
    actual = {tuple(p['path_ids']): p['completed'] for p in data['paths']}
    assert actual == {(0,): 100, (1,): 100, (1, 3): 100}, actual
    assert data['raw_switches'] == 200 and data['resumed_scopes'] == 100
    assert data['censored_frames'] == 0
    assert set(c['key'] for c in raw['contexts']) == {'1110', '2220'}
    probe.base.write_json(output/'checked.json', dict(passed=True, **data))
    print('PASS: two contexts, 200 handoffs, 100 resumed IRQ scopes; CPU conserved')


if __name__ == '__main__':
    main()
