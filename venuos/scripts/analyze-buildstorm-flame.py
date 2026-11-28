#!/usr/bin/env python3
"""Join physical-function stack samples with independently counted entries."""

import argparse
from bisect import bisect_right
from collections import Counter, defaultdict
import hashlib
import importlib
import json
from pathlib import Path
import re
import subprocess

entry = importlib.import_module('buildstorm-entry-profile')
base, ROOT, LLVM = entry.timer.base, entry.ROOT, entry.LLVM


def integer(stream, first=None):
    head = stream.read(1) if first is None else first
    if len(head) != 1:
        raise ValueError('truncated bincode integer')
    tag = head[0]
    if tag <= 250:
        return tag
    size = {251: 2, 252: 4, 253: 8}.get(tag)
    if size is None:
        raise ValueError('invalid u64 bincode tag')
    data = stream.read(size)
    if len(data) != size:
        raise ValueError('truncated bincode payload')
    return int.from_bytes(data, 'little')


def records(path):
    with path.open('rb') as stream:
        while first := stream.read(1):
            begin = stream.tell() - 1
            timestamp = integer(stream, first)
            pc, sp, fp, cpu = [integer(stream) for _ in range(4)]
            method = stream.read(1)
            if method not in (b'\0', b'\1') or cpu >= 2**32:
                raise ValueError('invalid v3 fields')
            depth = integer(stream)
            if not 1 <= depth <= 1024:
                raise ValueError('invalid v3 stack depth')
            trace = [integer(stream) for _ in range(depth)]
            if trace[0] != pc or not pc or stream.tell() - begin > 256 * 1024:
                raise ValueError('invalid v3 trace')
            yield timestamp / 1e9, cpu, trace


def index_functions(rows):
    starts = [row['address'] for row in rows]
    def lookup(pc):
        i = bisect_right(starts, pc) - 1
        return i if i >= 0 and pc - starts[i] < rows[i]['size'] else f'[unresolved:0x{pc:x}]'
    return lookup


def static_calls(elf, rows, output, arch):
    path = output / 'disassembly.txt'
    with path.open('w') as destination:
        subprocess.run([LLVM / 'llvm-objdump', '-d', '--no-show-raw-insn', elf], stdout=destination, check=True)
    lookup = index_functions(rows)
    calls = set()
    with path.open() as source:
        for line in source:
            match = re.match(r'^\s*([0-9a-f]+):\s+(\S+)(.*)', line)
            if not match:
                continue
            mnemonic, operands = match[2], match[3].strip()
            links = (mnemonic in ('jal', 'jalr', 'c.jalr') and not operands.startswith(('zero,','x0,')) if arch == 'rv64' else
                     mnemonic == 'bl' or mnemonic == 'jirl' and operands.startswith(('$ra,', '$r1,')))
            if links:
                owner = lookup(int(match[1], 16))
                if isinstance(owner, int):
                    calls.add(owner)
    return calls


def entry_backedges(rows, disassembly, arch):
    lookup=index_functions(rows)
    found=set()
    for line in disassembly.open():
        match=re.match(r'^\s*([0-9a-f]+):\s+(\S+)(.*)',line)
        if not match:
            continue
        pc,mnemonic,operands=int(match[1],16),match[2],match[3].strip()
        owner=lookup(pc)
        if not isinstance(owner,int):
            continue
        links=(mnemonic in ('jal','jalr','c.jalr') and not operands.startswith(('zero,','x0,'))
               if arch=='rv64' else mnemonic=='bl' or mnemonic=='jirl' and operands.startswith(('$ra,','$r1,')))
        if not links and mnemonic.startswith(('b','j','c.b','c.j')):
            if any(int(target,16)==rows[owner]['address'] for target in re.findall(r'0x([0-9a-f]+)',operands)):
                found.add(owner)
    return found


def sampled(stacks, rows):
    run = stacks / f"{stacks.name}-1"
    # Callers pass an arch directory named rv64 or la64.
    window = json.loads((run / 'window.json').read_text())
    summary = dict(line.split(' = ', 1) for line in (run / 'qperf.summary.txt').read_text().splitlines())
    if any(int(summary.get(k, -1)) for k in ('dropped_samples', 'sample_failures')):
        raise ValueError('sampling lost records')
    original = json.loads((run / 'timed/resolve.stats.json').read_text())
    lookup = index_functions(rows)
    folded, leaves, parents, depths, cpus = Counter(), Counter(), Counter(), Counter(), Counter()
    raw, selected = 0, 0
    for timestamp, cpu, trace in records(run / 'qperf.bin'):
        raw += 1
        if not window['start_sec'] <= timestamp < window['stop_sec']:
            continue
        selected += 1
        frames = tuple(lookup(pc if i == 0 else pc - 1) for i, pc in enumerate(trace))
        leaves[frames[0]] += 1
        parents[frames[0], frames[1] if len(frames) > 1 else '[caller not recovered]'] += 1
        folded[tuple(reversed(frames))] += 1
        depths[len(frames)] += 1
        cpus[cpu] += 1
    if raw != int(summary['samples']) or selected != original['selected_records'] or selected != sum(leaves.values()):
        raise ValueError('independent v3 decode and qperf coverage disagree')
    return dict(raw=raw, selected=selected, folded=folded, leaves=leaves, parents=parents,
                depths=depths, cpus=cpus, frequency=int(summary['frequency_hz']), window=window)


def section_digests(elf):
    listing = subprocess.check_output(['readelf', '-SW', elf], text=True)
    sections = {}
    with elf.open('rb') as stream:
        for line in listing.splitlines():
            match = re.search(r'\[\s*\d+\]\s+(\S+)\s+\S+\s+([0-9a-f]+)\s+([0-9a-f]+)\s+([0-9a-f]+)', line)
            if not match or not (match[1] in ('.text','.head.text') or match[1].startswith('.debug_')):
                continue
            stream.seek(int(match[3],16))
            digest, remaining = hashlib.sha256(), int(match[4],16)
            while remaining:
                chunk = stream.read(min(remaining,4*1024*1024))
                if not chunk:
                    raise ValueError('truncated ELF section')
                digest.update(chunk)
                remaining -= len(chunk)
            sections[match[1]] = dict(address=match[2], size=int(match[4],16),sha256=digest.hexdigest())
    if '.text' not in sections or '.debug_info' not in sections:
        raise ValueError('missing code or DWARF sections')
    return sections


def inline_flame(stacks, output, window):
    arch=stacks.name
    elf=stacks/'assets'/arch/'starryos'
    copy=stacks/'analysis-symbols.elf'
    subprocess.run([LLVM/'llvm-objcopy','--regex','--strip-symbol=^\\$[xad].*',elf,copy],check=True)
    original, changed=section_digests(elf),section_digests(copy)
    if original != changed:
        raise ValueError('analysis symbol filtering changed code or DWARF')
    with (output/'inline-analyzer.log').open('w') as log:
        subprocess.run([ROOT/'tools/qperf/target/release/qperf-analyzer','resolve','-e',copy,
            stacks/f'{arch}-1/qperf.bin',stacks/'inline.folded','--strict-v3','--symbol-cache-size','65536',
            '--start-sec',str(window['start_sec']),'--stop-sec',str(window['stop_sec']),
            '--stats',output/'inline-stats.json','--flamegraph',output/'inline-flamegraph.svg',
            '--min-percent','0.05'],stdout=log,stderr=subprocess.STDOUT,check=True)
    proof=dict(original_elf_sha256=base.sha256(elf),analysis_elf_sha256=base.sha256(copy),
               unchanged_code_and_dwarf=original,removed='ELF assembly mapping symbols matching ^$[xad].*')
    base.write_json(stacks/'analysis-symbols-proof.json',proof)
    return proof


def analyze(stacks, entries, output, renderer):
    arch = stacks.name
    output.mkdir(parents=True, exist_ok=True)
    rows, raw_counts, counts, edges = entry.aggregate(entries)
    stack_manifest=json.loads((stacks/'manifest.json').read_text())
    entry_manifest=json.loads((entries/'manifest.json').read_text())
    if stack_manifest['assets'][arch]['kernel_sha256']!=entry_manifest['assets'][arch]['kernel_sha256']:
        raise ValueError('sampling and entry counters used different frozen kernel artifacts')
    if raw_counts['function_count']!=len(rows) or {c['cpu'] for c in raw_counts['cpus']}!=set(range(12)):
        raise ValueError('function-table or 12-vCPU coverage mismatch')
    elf = stacks / 'assets' / arch / 'starryos'
    if rows != entry.symbols(elf):
        raise ValueError('sampling and entry counter use different function tables')
    s = sampled(stacks, rows)
    linked = static_calls(elf, rows, entries, arch)
    backedges=entry_backedges(rows,entries/'disassembly.txt',arch)
    def name(key):
        if isinstance(key,int):
            return rows[key]['name'].replace(';','[semicolon]') if key<len(rows) else '[unknown return-address owner]'
        return str(key)
    folded = stacks / 'physical.folded'
    folded.write_text(''.join(';'.join(name(f) for f in frames) + f' {weight}\n'
                              for frames, weight in sorted(s['folded'].items(), key=lambda x: str(x[0]))))
    with (output / 'flamegraph.svg').open('w') as destination:
        subprocess.run(['perl', renderer, '--title', f'Venuos {arch.upper()} BuildStorm kernel physical frames',
                        '--countname', 'samples', '--width', '2400', '--minwidth', '0.05', folded],
                       stdout=destination, check=True)
    inline_proof=inline_flame(stacks,output,s['window'])
    inline_stats=json.loads((output/'inline-stats.json').read_text())
    if inline_stats['selected_records'] != s['selected']:
        raise ValueError('inline and physical sample selections disagree')
    inline_leaves,inline_parents=Counter(),defaultdict(Counter)
    with (stacks/'inline.folded').open() as stream:
        for line in stream:
            frames,weight=line.rstrip().rsplit(' ',1)
            frames,weight=frames.split(';'),int(weight)
            inline_leaves[frames[-1]]+=weight
            inline_parents[frames[-1]][frames[-2] if len(frames)>1 else '[caller not recovered]']+=weight
    if sum(inline_leaves.values())!=s['selected']:
        raise ValueError('inline leaf weights do not reconcile')
    inline_ranking=[dict(function=f,samples=n,kernel_sample_percent=100*n/s['selected'],
        sample_time_equivalent_s=n/s['frequency'],
        sample_parents=[dict(function=p,samples=v) for p,v in inline_parents[f].most_common(10)])
        for f,n in inline_leaves.most_common()]
    base.write_json(output/'inline-leaf-time-ranking.json',inline_ranking)
    counted_parents = defaultdict(Counter)
    for (callee, caller), calls in edges.items():
        counted_parents[callee][caller] += calls
    sampled_parents = defaultdict(Counter)
    for (callee, caller), samples in s['parents'].items():
        sampled_parents[callee][caller] += samples
    def parents_for(callee, source, unit):
        return [{**({'id': caller} if isinstance(caller, int) else {}),
                 'function': name(caller), unit: value,
                 'percent_of_callee':100*value/sum(source[callee].values())}
                for caller, value in source[callee].most_common(10)]
    hotspots = []
    for leaf, samples in s['leaves'].most_common():
        row = dict(function=name(leaf), samples=samples, kernel_sample_percent=100*samples/s['selected'],
            sample_time_equivalent_s=samples/s['frequency'],
            recovered_sample_parents=parents_for(leaf, sampled_parents, 'samples'))
        if isinstance(leaf, int):
            row.update(id=leaf, address=f"0x{rows[leaf]['address']:x}", counted_entries=counts[leaf],
                has_link_call_instruction=leaf in linked,
                has_internal_branch_to_entry=leaf in backedges,
                entry_callers=parents_for(leaf, counted_parents, 'calls'))
        hotspots.append(row)
    ranking = []
    for f, calls in counts.most_common():
        ranking.append(dict(id=f, function=name(f), address=f"0x{rows[f]['address']:x}", calls=calls,
            calls_per_host_second=calls/raw_counts['host_window_s'],
            leaf_samples=s['leaves'][f], has_link_call_instruction=f in linked,
            has_internal_branch_to_entry=f in backedges,
            observed_as_sample_leaf=s['leaves'][f] > 0,
            callers=parents_for(f, counted_parents, 'calls')))
    base.write_json(output / 'leaf-time-ranking.json', hotspots)
    base.write_json(output / 'entry-ranking.json', ranking)
    base.write_json(output / 'machine-leaf-entry-ranking.json', [r for r in ranking if not r['has_link_call_instruction']])
    base.write_json(output / 'sample-leaf-entry-ranking.json', [r for r in ranking if r['observed_as_sample_leaf']])
    for filename, headers, data in [
        ('leaf-time-ranking.tsv', ['samples','kernel_sample_percent','sample_time_equivalent_s','function','counted_entries'], hotspots),
        ('entry-ranking.tsv', ['calls','leaf_samples','has_link_call_instruction','has_internal_branch_to_entry','function'], ranking),
    ]:
        (output / filename).write_text('\t'.join(headers)+'\n'+''.join(
            '\t'.join(str(r.get(k,'NA')) for k in headers)+'\n' for r in data))
    with (output/'entry-callers.tsv').open('w') as stream:
        stream.write('calls\tcallee\treturn_address_owner\n')
        for (callee,caller),calls in edges.most_common():
            stream.write(f'{calls}\t{name(callee)}\t{name(caller)}\n')
    report = dict(arch=arch, sampling=dict(raw_records=s['raw'], timed_records=s['selected'],
        frequency_hz=s['frequency'], cpu_samples=dict(s['cpus']), depth_histogram=dict(s['depths']),
        window=s['window'], unresolved_leaf_samples=sum(v for k,v in s['leaves'].items() if not isinstance(k,int))),
        entries=dict(function_count=len(rows), total=sum(counts.values()), observed_functions=len(counts),
                     caller_edges=len(edges), window_s=raw_counts['host_window_s'],
                     unknown_caller_calls=sum(v for (f,c),v in edges.items() if c==len(rows))),
        analysis_symbol_copy=inline_proof,
        top_time=hotspots[:30], top_inline_time=inline_ranking[:30], top_calls=ranking[:30],
        top_sample_leaf_calls=[r for r in ranking if r['observed_as_sample_leaf']][:30],
        top_machine_leaf_calls=[r for r in ranking if not r['has_link_call_instruction']][:30],
        input_sha256={str(p):base.sha256(p) for p in [elf, stacks/f'{arch}-1/qperf.bin',
            entries/'entries.json',entries/'functions.json',renderer]},
        limitations=[
            'Sample weights estimate self-time hotspots; samples/frequency is a sampling-time equivalent, not accumulated CPU time or measured invocation durations.',
            'qperf uses a global host-time budget gated on kernel execution, not per-vCPU CPU-clock sampling.',
            'Entries are emitted STT_FUNC executions; inlined calls and symbols without sized FUNC entries are not counted.',
            'A function with an internal non-link branch to its first instruction can count loop re-entry; such functions are explicitly flagged.',
            'Callers are owners of RA-1; tail calls can retain an ancestor return address and unknown callers remain explicit.',
            'Hardware exception entries do not follow a normal function-call ABI; their RA owners are not necessarily the entry source.',
            'Recovered FP parents can skip frameless assembly or prologues; entry callers are reported separately.',
            'Machine-leaf means no decoded link-call instruction; sampled leaves are reported independently.',
            'Sampling uses QEMU 11.1.1; entry counts use official QEMU 10.0.2 in separate full runs. Neither is a timing benchmark.',
            'One full diagnostic run per architecture/method; current RV64/LA64 memory policies differ.'
        ])
    base.write_json(output / 'summary.json', report)
    return report


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--stacks',type=Path,required=True)
    parser.add_argument('--entries',type=Path,required=True)
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--renderer',type=Path,required=True)
    args=parser.parse_args()
    results={arch:analyze(args.stacks.resolve()/arch,args.entries.resolve()/arch,
                         args.output.resolve()/arch,args.renderer.resolve()) for arch in ('rv64','la64')}
    base.write_json(args.output.resolve()/'summary.json',results)


if __name__=='__main__':
    main()
