#!/usr/bin/env python3
"""Validate and analyze Venuos scoped CPU/scheduler/syscall observation artifacts."""

import argparse
import base64
import bisect
from collections import Counter, defaultdict
import csv
import errno
import gzip
import hashlib
import json
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tempfile


def read_run(console, index):
    sections = re.split(r'(?m)^VENUOS_OBSERVATION_META ', console)[1:]
    if not 0 <= index < len(sections):
        raise ValueError('observation run index is absent')
    header, body = sections[index].split('\n', 1)
    meta = json.loads(header)
    if (meta.get('format') not in (1, 2) or meta['lost'] or meta['deferred_dropped_delta']
            or meta['end_ns'] <= meta['begin_ns']):
        raise ValueError('invalid observation metadata or recorded loss')
    body = body.split('VENUOS_PROFILE_BEGIN',1)[0]
    if ('VENUOS_OBSERVATION_PASS' not in body
            or not re.search(r'(?m)^VENUOS_PROFILE_PASS [^\r\n]*\blost=0(?:\s|$)', body)):
        raise ValueError('observation/probe completion was not verified')
    artifacts = {}
    for match in re.finditer(
            r'(?m)^VENUOS_ARTIFACT_BEGIN kind=(\w+) bytes=(\d+) encoding=base64-gzip\r?\n'
            r'(.*?)^VENUOS_ARTIFACT_END kind=\1\r?$', body, re.S | re.M):
        kind, count, payload = match.groups()
        if kind in artifacts:
            raise ValueError('duplicate artifact')
        lines = payload.splitlines()
        if any(not line.startswith('VENUOS_ARTIFACT_DATA ') for line in lines):
            raise ValueError('unexpected data in artifact transport')
        packed = b''.join(base64.b64decode(line.split(' ', 1)[1], validate=True) for line in lines)
        if len(packed) != int(count):
            raise ValueError('artifact length mismatch')
        artifacts[kind] = (packed, gzip.decompress(packed))
    if set(artifacts) != {'EVENTS', 'MAPPINGS'}:
        raise ValueError('missing observation artifacts')
    raw = artifacts['EVENTS'][1]
    if len(raw) % 160 or len(raw) // 160 != meta['events']:
        raise ValueError('event count/size mismatch')
    events = [tuple(words) for words in struct.iter_unpack('<20Q', raw)]
    if any(not 1 <= event[0] <= 6 or event[1] == 0 for event in events):
        raise ValueError('invalid event record')
    if {str(kind):count for kind,count in Counter(row[0] for row in events).items()} != meta['kinds']:
        raise ValueError('event kind counts differ from metadata')
    return meta, events, json.loads(artifacts['MAPPINGS'][1]), artifacts


def analyze(meta, raw_events):
    begin, end = meta['begin_ns'], meta['end_ns']
    events = sorted((event for event in raw_events if begin <= event[1] <= end), key=lambda row: (row[1], row[0]))
    in_window = len(events)
    targets = {event[3] for event in raw_events if event[0] == 5 and event[1] <= end}
    events = [event for event in events if event[0] not in (2,3,4)
              or (event[3] in targets or (event[0]==2 and event[4] in targets))]
    identities, running, blocked, ready = {}, {}, {}, {}
    boundary, switched = Counter(), set()
    runtime, sleep, queue = Counter(), Counter(), Counter()
    wake_latencies, unknown, syscall_rows, futex_rows, cpu_rows = [], Counter(), [], [], []
    for event in events:
        kind, timestamp, identity, subject = event[:4]
        values, stack = event[4:12], event[12:20]
        if identity and kind in (1, 4, 6):
            identities[subject] = identity
        if kind == 1:
            syscall, elapsed, result, address, operation = values[:5]
            result = result if result < 2**63 else result - 2**64
            row = (subject, identity, timestamp, syscall, elapsed, result, address, operation, stack)
            syscall_rows.append(row)
            if syscall == 98:
                futex_rows.append(row)
        elif kind == 4:
            if not 1 <= values[2] <= 8 or values[1] not in (0, 1) or stack[0] == 0:
                raise ValueError('invalid CPU sample')
            cpu_rows.append(event)
        elif kind == 2:
            next_thread, reason, cpu = values[:3]
            previous = running.pop(cpu, None)
            if previous:
                previous_id, since = previous
                if previous_id == subject:
                    runtime[subject] += timestamp - since
                elif previous_id in targets or subject in targets:
                    unknown['missing_target_switch_edge'] += 1
            if subject in targets:
                switched.add(subject)
                if reason == 3:
                    blocked[subject] = timestamp
                elif reason in (1, 2, 5):
                    ready[subject] = timestamp
                elif reason == 4:
                    blocked.pop(subject, None)
                    ready.pop(subject, None)
                else:
                    raise ValueError(f'unknown ax-task switch reason {reason}')
            if next_thread in targets:
                if next_thread in ready:
                    latency = timestamp - ready.pop(next_thread)
                    queue[next_thread] += latency
                    wake_latencies.append(latency)
                elif next_thread in blocked:
                    unknown['blocked_to_run_without_wake'] += 1
                    blocked.pop(next_thread)
            running[cpu] = (next_thread, timestamp)
        elif kind == 3:
            if subject in blocked:
                sleep[subject] += timestamp - blocked.pop(subject)
                ready[subject] = timestamp
            elif subject in targets:
                if meta.get('format') == 2 and subject not in switched:
                    boundary['wake_without_pre_window_block'] += 1
                else:
                    unknown['wake_without_known_block'] += 1
    for cpu, (thread, since) in running.items():
        if thread in targets:
            (boundary if meta.get('format') == 2 else unknown)['target_running_at_window_end'] += 1
    report = {
        'phase': meta['phase'], 'lifecycle_context_events': sum(e[0] in (5,6) and not begin <= e[1] <= end for e in raw_events), 'window_ns': end - begin, 'events_in_window': len(events),
        'events_outside_window': len(raw_events) - in_window,
        'scheduler_cpu_events_outside_tree': in_window - len(events), 'event_kinds': dict(Counter(row[0] for row in events)),
        'cpu_samples': len(cpu_rows), 'cpu_user_samples': sum(row[5] == 1 for row in cpu_rows),
        'cpu_kernel_samples': sum(row[5] == 0 for row in cpu_rows),
        'cpu_stacks_at_depth_limit': sum(row[7] == 0 for row in cpu_rows),
        'cpu_unwind_stop_counts': dict(Counter({0:'depth_limit',1:'end_or_invalid_fp',2:'unreadable_frame',3:'privilege_mismatch'}.get(row[7],'unknown') for row in cpu_rows)),
        'window_boundary_counts': dict(boundary), 'scheduler_unknown_transitions': dict(unknown), 'tracked_runtime_threads': len(targets),
        'threads': {str(thread): {'identity':identities.get(thread), 'observed_on_cpu_ns':runtime[thread],
            'blocked_to_wake_ns':sleep[thread], 'runnable_to_run_ns':queue[thread]} for thread in sorted(targets)},
        'runnable_latency_sample_ns': quantiles(wake_latencies),
        'limits': ['Timer opportunity sampling, at most 20 Hz per CPU; IRQ-disabled intervals can delay sampling.',
                   'Stacks are bounded to eight frames. Stops distinguish depth limit, unreadable frames, privilege changes and end-or-invalid FP; no full-unwind claim is made.',
                   'Thread time sums overlap; they are not a decomposition of workload wall time.',
                   'Missing scheduler transitions remain unknown, not counted as lock or runqueue delay.',
                   'Window-edge running/blocked/ready intervals are censored; totals cover complete observed intervals only.',
                   'User mapping snapshots have capture timestamps; generated/deleted images remain unresolved.'],
    }
    return report, syscall_rows, futex_rows, cpu_rows


def quantiles(values):
    values = sorted(values)
    if not values:
        return {'count': 0}
    return {'count':len(values), 'total':sum(values), 'max':values[-1],
            **{name:values[min(len(values)-1, int((len(values)-1)*fraction))]
               for name, fraction in [('sample_p50',.5),('sample_p95',.95),('sample_p99',.99)]}}


def write_csv(path, header, rows):
    with path.open('w') as output:
        writer = csv.writer(output, delimiter='\t')
        writer.writerow(header)
        writer.writerows(rows)


def process_epochs(events):
    epochs = defaultdict(list)
    for row in events:
        if row[0] == 5:
            epochs[row[5]].append((row[1], 5, row[3]))
        elif row[0] == 6:
            epochs[row[2] >> 32].append((row[1], 6, row[3]))
    for rows in epochs.values():
        rows.sort()
    return epochs


def process_epoch(identity, timestamp, epochs):
    tgid = identity >> 32
    rows = epochs.get(tgid, [])
    index = bisect.bisect_right(rows, (timestamp, 1 << 64, 1 << 64))
    if not index:
        return f'scope-root:{tgid}'
    when, kind, runtime = rows[index - 1]
    return f'{"exec" if kind == 6 else "fork"}:{runtime:x}:{when}'


def distributions(output, syscalls, futex, events=()):
    grouped = defaultdict(list)
    for _, _, _, number, elapsed, result, _, _, _ in syscalls:
        grouped[(number, result)].append(elapsed)
    write_csv(output/'syscall-latency.tsv', ['syscall','result','samples','total_ns','max_ns','sample_p50_ns','sample_p95_ns','sample_p99_ns'],
              ((number,result,*[quantiles(values)[key] for key in ('count','total','max','sample_p50','sample_p95','sample_p99')])
               for (number,result),values in sorted(grouped.items())))
    grouped = defaultdict(list)
    epochs = process_epochs(events)
    for _, identity, timestamp, _, elapsed, result, address, operation, stack in futex:
        epoch = process_epoch(identity, timestamp, epochs)
        grouped[(identity>>32,epoch,address,operation,result,stack)].append(elapsed)
    rows, histogram = [], []
    for (tgid,epoch,address,operation,result,stack), values in sorted(grouped.items()):
        stats = quantiles(values)
        scope = 'private' if operation & 128 else 'shared-unmerged'
        command = operation & ~(128 | 256)
        command_name = {0:'WAIT',1:'WAKE',2:'FD',3:'REQUEUE',4:'CMP_REQUEUE',5:'WAKE_OP',6:'LOCK_PI',7:'UNLOCK_PI',8:'TRYLOCK_PI',9:'WAIT_BITSET',10:'WAKE_BITSET',11:'WAIT_REQUEUE_PI',12:'CMP_REQUEUE_PI',13:'LOCK_PI2'}.get(command,str(command))
        result_name = errno.errorcode.get(-result,'UNKNOWN') if result < 0 else 'success'
        rows.append((tgid,epoch,f'0x{address:x}',operation,scope,result,stats['count'],stats['total'],stats['max'],
                     stats['sample_p50'],stats['sample_p95'],stats['sample_p99'],','.join(f'{pc:x}' for pc in stack if pc),command_name,result_name))
        for bucket,count in sorted(Counter(value.bit_length() for value in values).items()):
            histogram.append((tgid,epoch,f'0x{address:x}',operation,result,1<<(bucket-1) if bucket else 0,(1<<bucket)-1,count,','.join(f'{pc:x}' for pc in stack if pc)))
    write_csv(output/'futex-objects.tsv',['tgid','process_epoch','address','op_flags','scope','result','samples','total_ns','max_ns','sample_p50_ns','sample_p95_ns','sample_p99_ns','user_stack','command','result_name'],rows)
    write_csv(output/'futex-histogram.tsv',['tgid','process_epoch','address','op_flags','result','bucket_low_ns','bucket_high_ns','samples','user_stack'],histogram)


def symbols(output, cpu, mappings, kernel, image, arch, all_events=(), folded_name="cpu"):
    """Resolve frozen system images only; never guess a single ELF for all PIDs."""
    generations = process_epochs(all_events)
    epochs = {tgid: [row[0] for row in rows] for tgid,rows in generations.items()}
    cache, segments, resolved, unresolved = {}, {}, {}, 0
    requests, references = defaultdict(set), {}
    with tempfile.TemporaryDirectory(prefix='venuos-symbols-') as temporary:
        temporary = Path(temporary)
        for event in cpu:
            identity, timestamp, is_user, stack = event[2], event[1], event[5], event[12:20]
            times = epochs.get(identity >> 32, [])
            epoch = bisect.bisect_right(times, timestamp)
            low, high = times[epoch-1] if epoch else 0, times[epoch] if epoch < len(times) else 2**64
            snapshots = [row for row in mappings if row.get('identity',0)>>32 == identity>>32
                         and row.get('maps') and low <= row['capture_ns'] < high]
            snapshot = min(snapshots,key=lambda row:abs(row['capture_ns']-timestamp)) if snapshots else None
            for pc in stack:
                if not pc:
                    continue
                key = (identity, timestamp, is_user, pc)
                if not is_user and kernel:
                    references[key] = (kernel,pc)
                    requests[kernel].add(pc)
                    continue
                if not is_user or not snapshot or not image:
                    continue
                for line in snapshot['maps'].splitlines():
                    fields = line.split(maxsplit=5)
                    if len(fields) != 6:
                        continue
                    start,stop = (int(word,16) for word in fields[0].split('-'))
                    if not start <= pc < stop:
                        continue
                    path = fields[5]
                    # Runtime-generated images may differ from the initial disk.
                    if not re.fullmatch(r'/(?:venuos-profile|(?:usr/|bin/|lib/|lib64/|root/\.rustup/)[A-Za-z0-9_./+@-]+)',path):
                        break
                    if path not in cache:
                        elf = temporary / hashlib.sha256(path.encode()).hexdigest()
                        status = subprocess.run(['debugfs',str(image),'-R',f'dump {path} {elf}'],capture_output=True)
                        cache[path] = elf if status.returncode == 0 and elf.exists() else None
                    elf = cache[path]
                    if not elf:
                        break
                    offset = pc-start+int(fields[2],16)
                    if elf not in segments:
                        headers = subprocess.run(['readelf','-lW',str(elf)],capture_output=True,text=True,check=True)
                        segments[elf] = []
                        for line in headers.stdout.splitlines():
                            parts = line.split()
                            if parts and parts[0] == 'LOAD':
                                segments[elf].append((int(parts[1],16),int(parts[2],16),int(parts[4],16)))
                    for file_offset,virtual,length in segments[elf]:
                        if file_offset <= offset < file_offset+length:
                            address = virtual+offset-file_offset
                            references[key]=(elf,address)
                            requests[elf].add(address)
                            break
                    break
        tool = shutil.which(f'{arch}-linux-musl-addr2line') or shutil.which('addr2line')
        if tool:
            for elf, addresses in requests.items():
                ordered = sorted(addresses)
                result = subprocess.run([tool,'-C','-f','-e',str(elf)],input=''.join(f'{pc:x}\n' for pc in ordered),capture_output=True,text=True,check=True)
                lines = result.stdout.splitlines()
                if len(lines) != 2*len(ordered):
                    raise ValueError('symbolizer output length mismatch')
                for index,address in enumerate(ordered):
                    if lines[2*index] != '??':
                        resolved[(elf,address)] = lines[2*index]
        folded = Counter()
        for event in cpu:
            identity,timestamp,is_user = event[2],event[1],event[5]
            labels = []
            for pc in event[12:20]:
                if pc:
                    label = resolved.get(references.get((identity,timestamp,is_user,pc)))
                    if label is None:
                        unresolved += 1
                        label = f'[unresolved:0x{pc:x}]'
                    labels.append(label.replace(';', '[semicolon]'))
            generation = process_epoch(identity, timestamp, generations)
            folded[';'.join([f'{"user" if is_user else "kernel"}:tgid={identity>>32}:epoch={generation}',*reversed(labels)])] += 1
        (output/f'{folded_name}.folded').write_text(''.join(f'{stack} {count}\n' for stack,count in folded.most_common()))
    return {'resolved_addresses':len(resolved),'unresolved_frame_occurrences':unresolved,
            'policy':'nearest same-exec-epoch process snapshot and frozen system ELF; generated images are unresolved'}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('console',type=Path)
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--run-index',type=int,default=0)
    parser.add_argument('--kernel-elf',type=Path)
    parser.add_argument('--image',type=Path)
    parser.add_argument('--arch',choices=['loongarch64','riscv64'],default='loongarch64')
    args=parser.parse_args()
    for source in (args.console,args.kernel_elf,args.image):
        if source is not None and not source.is_file():
            parser.error(f'input does not exist: {source}')
    console = args.console.read_text(errors='replace')
    meta,events,mappings,artifacts=read_run(console,args.run_index)
    if args.kernel_elf:
        symbols_text = subprocess.check_output(['nm','-Pg','--defined-only',str(args.kernel_elf)],text=True)
        linked = re.search(r'(?m)^__someboot_main T ([0-9a-fA-F]+)',symbols_text)
        runtime = re.search(r'Jumping to main entry point at (0x[0-9a-fA-F]+)',console)
        if linked is None or runtime is None or int(linked[1],16) != int(runtime[1],16):
            raise ValueError('kernel runtime/link address agreement could not be verified')
    output=args.output.resolve();output.mkdir(parents=True)
    report,syscalls,futex,cpu=analyze(meta,events)
    for kind,(packed,_) in artifacts.items():
        (output/f'{kind.lower()}.gz').write_bytes(packed)
    distributions(output,syscalls,futex,events)
    report['symbolization']=symbols(output,cpu,mappings,args.kernel_elf,args.image,args.arch,events)
    # Folded call-site weights count samples, never accumulated wait duration.
    call_sites = [(4, row[2], row[1], row[0], 0, 1, sum(bool(pc) for pc in row[8]), 1,
                   0, 0, 0, 0, *row[8]) for row in futex if row[8][0]]
    report['futex_call_sites'] = symbols(output,call_sites,mappings,args.kernel_elf,args.image,args.arch,
                                        events,folded_name='futex-call-sites')
    write_csv(output/'scheduler-events.tsv',['kind','timestamp_ns','identity','runtime_id','v0','v1','v2','v3'],
              (event[:8] for event in sorted(events,key=lambda row:row[1]) if event[0] in (2,3,5,6)))
    report['metadata']=meta
    report['source_sha256']=hashlib.sha256(args.console.read_bytes()).hexdigest()
    report['symbol_inputs'] = {}
    for name,source in [('kernel_elf',args.kernel_elf),('image',args.image)]:
        if source:
            with source.open('rb') as stream:
                report['symbol_inputs'][name] = {'path':str(source),'sha256':hashlib.file_digest(stream,'sha256').hexdigest()}
    (output/'report.json').write_text(json.dumps(report,indent=2)+'\n')
    print(json.dumps({key:value for key,value in report.items() if key!='threads'},indent=2))


if __name__=='__main__':
    main()
