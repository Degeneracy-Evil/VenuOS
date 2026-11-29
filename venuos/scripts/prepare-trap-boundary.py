#!/usr/bin/env python3
"""Resolve frozen trap boundaries and validate context-attributed CPU accounting."""
from collections import Counter, defaultdict
import importlib
import json
from pathlib import Path
import re
import subprocess

timer = importlib.import_module('buildstorm-timer-experiment')
base, ROOT, LLVM = timer.base, timer.ROOT, timer.LLVM
NAMES = ['kernel_trap', 'hal_irq', 'timer', 'irq_return_preempt']
SHORTS = ['save_kernel', 'save_user', 'restore_kernel', 'restore_user',
          'enter_user_including_restore', 'raw_context_switch',
          'return_transition_kernel', 'return_transition_user']


def instructions(text):
    return [(int(m[1], 16), m[2], m[3].strip()) for line in text.splitlines()
            if (m := re.match(r'^\s*([0-9a-f]+):\s+(\S+)(.*)', line))]


def prepare(output, elf, arch):
    rows = json.loads((ROOT/f'venuos/logs/flame-20261128/entries/{arch}/functions.json').read_text())
    wanted = [
        'riscv_trap_handler' if arch == 'rv64' else 'loongarch64_trap_handler',
        'ax_hal::irq::handle_trap_irq',
        'ax_runtime::clock_event_runtime::timer_irq_handler',
        'ax_runtime::sync_provider::context_preempt_exit_irq_return']
    functions = [next(r for r in rows if r['name'] == name) for name in wanted]
    listing = subprocess.check_output([LLVM/'llvm-nm', '-n', elf], text=True)
    symbols = {s[2]: int(s[0], 16) for line in listing.splitlines()
               if len(s := line.split()) == 3}
    vector = symbols['trap_vector_base' if arch == 'rv64' else 'exception_entry_base']
    user = symbols['enter_user']
    text = subprocess.check_output([LLVM/'llvm-objdump', '-d', '--no-show-raw-insn',
        f'--start-address={vector}', f'--stop-address={user+600}', elf], text=True)
    (output/'entry.asm').write_text(text)
    asm = instructions(text)
    restore = int(re.search(r'^([0-9a-f]+) <\.Ltrap_return>:', text, re.M)[1], 16)
    user_exit, = [pc for pc, op, _ in asm if op == 'ret' and vector <= pc < user]
    priv_return, = [pc for pc, op, _ in asm if op in ('sret', 'ertn')]
    branch, = [(i, pc, operands) for i, (pc, op, operands) in enumerate(asm)
               if restore <= pc < priv_return and op == ('beqz' if arch == 'rv64' else 'bnez')]
    i, pc, operands = branch
    destination = operands.split(',', 1)[1].strip().split()[0]
    user_branch = int(destination, 16) if arch == 'rv64' else pc+int(destination)
    kernel_branch = asm[i+1][0]
    sites = [(2, 0, vector), (3, 0, user_exit), (4, 0, user),
             (5, 0, restore), (6, 0, user_branch), (7, 0, kernel_branch),
             (8, 0, priv_return)]
    saved = (ROOT/f'venuos/logs/flame-20261128/entries/{arch}/disassembly.txt').read_text()
    decoded = instructions(saved)
    for fn, row in enumerate(functions):
        rets = [pc for pc, op, _ in decoded
                if row['address'] <= pc < row['address']+row['size'] and op == 'ret']
        assert len(rets) == 1, (row['name'], rets)
        sites.append((0, fn, row['address']))
        if fn:
            sites.extend((1, fn, pc) for pc in rets)
    # The provider can tail-call the slow scheduling helper. A matched
    # caller continuation includes its cleanup and any suspended interval.
    irq = functions[1]
    continuations = []
    for i, (pc, op, operands) in enumerate(decoded[:-1]):
        if not irq['address'] <= pc < irq['address']+irq['size']:
            continue
        call = op in ('jal', 'jalr', 'call') if arch == 'rv64' else (
            op == 'bl' or (op == 'jirl' and operands.startswith('$ra,')))
        if call:
            continuations.append(decoded[i+1][0])
    sites.extend((12, 3, pc) for pc in continuations)
    switch = next(r for r in rows if r['name'].endswith('::context::context_switch_raw'))
    end, = [pc for pc, op, _ in decoded
            if switch['address'] <= pc < switch['address']+switch['size'] and op == 'ret']
    sites += [(9, 0, switch['address']), (10, 0, end)]
    plan = next(r for r in rows if r['name'].endswith('::dispatch::execute_switch_plan'))
    sites.append((11, 0, plan['address']))
    assert len({pc for _, _, pc in sites}) == len(sites)
    (output/'sites.tsv').write_text(''.join(f'{event} {fn} {pc:x}\n' for event, fn, pc in sites))
    evidence = dict(functions=functions, sites=[dict(event=e, fn=f, pc=hex(p)) for e, f, p in sites],
                    kernel_sha256=base.sha256(elf))
    base.write_json(output/'boundaries.json', evidence)
    return evidence


def aggregate(raw):
    assert raw['started'] and raw['stopped']
    totals = defaultdict(Counter)
    censored = 0
    for ctx in raw['contexts']:
        paths = ctx['paths']
        pending, pending_cpu = Counter(), Counter()
        for path, cpu in ctx['frames']:
            pending[path] += 1
            pending_cpu[path] += cpu
        censored += len(ctx['frames'])
        for p in paths:
            assert p['entries'] == p['completed']+pending[p['id']]
            assert p['completed'] == sum(p['histogram'])
            assert p['cpu_ns'] == p['completed_cpu_ns']+pending_cpu[p['id']]
            assert p['cpu_ns'] == p['self_cpu_ns']+sum(
                q['cpu_ns'] for q in paths if q['parent'] == p['id']+1)
            if p['fn'] == 1:
                assert p['cpu_ns'] == p['irq_dispatch_ns']+p['irq_return_ns']
            chain = [p['fn']]
            parent = p['parent']
            while parent:
                node = paths[parent-1]
                chain.append(node['fn'])
                parent = node['parent']
                assert len(chain) <= 32
            row = totals[tuple(reversed(chain))]
            for key in ('entries', 'completed', 'cpu_ns', 'self_cpu_ns', 'completed_cpu_ns',
                        'span_wall_ns', 'irq_dispatch_ns', 'irq_return_ns', 'plans', 'switches'):
                row[key] += p[key]
            row['censored'] += pending[p['id']]
    paths = []
    for chain, row in sorted(totals.items()):
        paths.append(dict(path_ids=chain, path=[NAMES[i] for i in chain], **row,
            mean_completed_cpu_us=row['completed_cpu_ns']/row['completed']/1000 if row['completed'] else None,
            mean_completed_wall_us=row['span_wall_ns']/row['completed']/1000 if row['completed'] else None))
    cpus = raw['cpus']
    assert all(c['ended'] or c['idle'] or not c['seen'] for c in cpus), 'unobserved busy tail'
    kernel = sum(c['kernel_cpu_ns'] for c in cpus)
    assert sum(p['cpu_ns'] for p in paths if len(p['path_ids']) == 1) <= kernel
    shorts = {key: dict(calls=sum(c['shorts'][i][0] for c in cpus),
                       cpu_ns=sum(c['shorts'][i][1] for c in cpus))
              for i, key in enumerate(SHORTS)}
    for v in shorts.values():
        v['mean_cpu_us'] = v['cpu_ns']/v['calls']/1000 if v['calls'] else None
    return dict(paths=paths, shorts=shorts, kernel_cpu_s=kernel/1e9,
        user_cpu_s=sum(c['user_cpu_ns'] for c in cpus)/1e9,
        probe_cpu_s=sum(c['probe_cpu_ns'] for c in cpus)/1e9,
        contexts=len(raw['contexts']), censored_frames=censored,
        raw_switches=sum(c['switches'] for c in cpus),
        resumed_scopes=sum(c['resumed_scopes'] for c in cpus),
        migrated_resumptions=sum(c['migrations'] for c in cpus),
        host_window_s=(raw['stop_wall_ns']-raw['start_wall_ns'])/1e9,
        maximum_stop_observation_lag_s=max(
            (c['end_wall_ns']-raw['stop_wall_ns'])/1e9 for c in cpus if c['ended']))
