#!/usr/bin/env python3
"""Measure paired timer call paths on frozen kernels with official QEMU."""
import argparse
from collections import defaultdict
import copy
import importlib
import json
import os
import re
from pathlib import Path
import shlex
import shutil
import subprocess

flame = importlib.import_module('buildstorm-flame')
base, cold, ROOT = flame.base, flame.cold, flame.ROOT
base.TARGETS['rv64'] = (base.TARGETS['rv64'][0], 12, 'riscv64')
NAMES = ['timer', 'clock', 'wake']


def aggregate(raw):
    if not raw['started'] or not raw['stopped']:
        raise ValueError('incomplete marker window')
    totals = defaultdict(lambda: dict(entries=0, completed=0, cpu_ns=0, raw_cpu_ns=0,
        wall_ns=0, self_cpu_ns=0, min_ns=2**64-1, max_ns=0, histogram=[0]*64))
    for cpu in raw['cpus']:
        if cpu['depth']:
            raise ValueError('active root at QEMU exit')
        paths = cpu['paths']
        for p in paths:
            assert p['entries'] == p['completed'] == sum(p['histogram'])
            assert p['raw_cpu_ns'] >= p['cpu_ns'] >= p['self_cpu_ns']
            children = [q for q in paths if q['parent'] == p['id']+1]
            assert p['self_cpu_ns'] + sum(q['cpu_ns'] for q in children) == p['cpu_ns']
            chain = [p['fn']]
            parent = p['parent']
            while parent:
                node = paths[parent-1]
                chain.append(node['fn'])
                parent = node['parent']
                assert len(chain) <= 32
            row = totals[tuple(reversed(chain))]
            for key in ('entries','completed','cpu_ns','raw_cpu_ns','wall_ns','self_cpu_ns'):
                row[key] += p[key]
            row['min_ns'] = min(row['min_ns'],p['min_ns'])
            row['max_ns'] = max(row['max_ns'],p['max_ns'])
            row['histogram'] = [a+b for a,b in zip(row['histogram'],p['histogram'])]
    result = []
    for chain,row in sorted(totals.items()):
        row['path_ids'] = chain
        row['mean_cpu_us'] = row['cpu_ns']/row['completed']/1000
        row['mean_wall_us'] = row['wall_ns']/row['completed']/1000
        row['quantiles_cpu_ns_bounds'] = {}
        for quantile in (.5,.95,.99):
            seen = 0
            for bucket,n in enumerate(row['histogram']):
                seen += n
                if seen >= quantile*row['completed']:
                    row['quantiles_cpu_ns_bounds'][str(quantile)] = [0 if bucket==0 else 2**bucket, 2**(bucket+1)]
                    break
        result.append(row)
    assert result and result[0]['path_ids'] == (0,)
    return result


def run(output, arch, plugin, prior, smoke):
    source = flame.SOURCES[arch]
    manifest = copy.deepcopy(json.loads((source/'manifest.json').read_text()))
    asset = manifest['assets'][arch]
    frozen = source/'assets'/arch
    base.verify_kernel_files(frozen, asset)
    original_dir = ROOT/f'venuos/logs/timer-sstc-20261127/counting/{arch}-1'
    original = original_dir/'rootfs.img'
    digest = json.loads((original_dir/'manifest.json').read_text())['assets'][arch]['image_sha256']
    cold.check_hash(original,digest)
    output.mkdir(parents=True,exist_ok=False)
    (output/'assets').symlink_to(source/'assets',target_is_directory=True)
    image=output/'rootfs.img'
    subprocess.run(['cp','--reflink=auto','--sparse=always','--',original,image],check=True)
    cold.check_hash(image,digest)
    env=os.environ.copy()
    if arch=='la64':
        shutil.copytree(frozen/'esp',output/'esp')
        shutil.copy2(frozen/'vars-template.fd',output/'vars.fd')
        env.update(STARRY_ESP=str(output/'esp'),STARRY_VARS=str(output/'vars.fd'),OVMF_CODE=str(frozen/'code.fd'))
    sites=[]
    selected=[]
    for fn,key in enumerate(NAMES):
        row=prior[arch]['timing_candidates'][key]
        assert row['returns']
        selected.append(dict(id=fn,key=key,**{k:row[k] for k in ('name','address','size','returns')}))
        sites.append(f'0 {fn} {row["address"]:x}')
        if key=='clock':
            # This function tail-calls irq_guard_exit on RV64. Capture the
            # caller's continuation on both architectures, including cleanup.
            listing=(ROOT/f'venuos/logs/flame-20261128/entries/{arch}/disassembly.txt').read_text()
            continuations=[]
            pending=False
            root=prior[arch]['timing_candidates']['timer']
            for line in listing.splitlines():
                match=re.match(r'^\s*([0-9a-f]+):\s+(.*)',line)
                if not match:continue
                pc=int(match[1],16)
                if pending:
                    continuations.append(hex(pc))
                    pending=False
                if root['address']<=pc<root['address']+root['size'] and '14on_clock_event>' in match[2]:
                    pending=True
            assert len(continuations)==2,continuations
            selected[-1]['continuations']=continuations
            sites.extend(f'2 {fn} {int(pc,16):x}' for pc in continuations)
        else:
            sites.extend(f'1 {fn} {int(pc,16):x}' for pc in row['returns'])
    (output/'sites.tsv').write_text('\n'.join(sites)+'\n')
    command=[ROOT/'venuos/scripts/run-qemu.sh','--arch',arch,'--image',image,
        '--kernel-bin',frozen/'starryos.bin','--smp','12','--mem','8G','--dry-run']
    if arch=='rv64':command+=['--initrd',frozen/'starryos.initramfs.cpio']
    qemu=shlex.split(subprocess.check_output(list(map(str,command)),cwd=ROOT,env=env,text=True))
    cold.check_hash(Path(qemu[0]),asset['qemu_sha256'])
    # Extract the marker words from the exact binaries installed in this image.
    words={}
    for kind in ('begin','end'):
        data=(original_dir/f'count-{kind}.readback').read_bytes()
        marker_elf=output/f'marker-{kind}.elf'
        marker_elf.write_bytes(data)
        section=output/f'marker-{kind}.text'
        subprocess.run([flame.timer.LLVM/'llvm-objcopy','--dump-section',f'.text={section}',marker_elf],check=True)
        words[kind]=int.from_bytes(section.read_bytes()[:4],'little')
    qemu+=['-plugin',f'{plugin},sites={output}/sites.tsv,out={output}/durations.json,begin={words["begin"]:x},end={words["end"]:x}']
    guest='/bin/sh /venuos-arch-diagnostic.sh'
    if smoke:
        guest='/venuos-arch-begin; sleep 2; /venuos-arch-end; sleep 1; echo IRQ_DURATION_SMOKE_PASS'
    manifest.update(affinity_mode='qmp-vcpu',requested_node=1,official_workload=not smoke,
        measurement='paired-irq-duration',instrumented=True,guest_command=guest,
        frozen_input=str(source),plugin_sha256=base.sha256(plugin),
        plugin_source_sha256=base.sha256(ROOT/'venuos/probes/irq-duration/plugin.c'),
        driver_sha256=base.sha256(Path(__file__)),functions=selected,marker_words=words)
    asset.update(image=str(image),image_sha256=digest,smp=12,memory='8G')
    base.write_json(output/'manifest.json',manifest)
    with image.open('r+b') as stream,cold.residency_probe(stream) as probe:
        cold.cool_private_disk(stream,probe,output)
        result=base.run_round(output,manifest,arch,1,14400,qemu_command=qemu)
    raw=json.loads((output/'durations.json').read_text())
    paths=aggregate(raw)
    if not result['ok']:raise ValueError('guest workload incomplete')
    reference=json.loads((ROOT/'venuos/logs/linux-comparison-rv12-20261127/plan.json').read_text())['expected_placement']
    affinity=json.loads((output/f'{arch}-1/affinity.json').read_text())
    placement={k:affinity[k] for k in reference}
    assert placement==reference
    base.verify_kernel_files(frozen,asset)
    cold.check_hash(image,digest)
    cold.check_hash(Path(qemu[0]),asset['qemu_sha256'])
    for p in paths:p['path']=[NAMES[i] for i in p['path_ids']]
    summary=dict(arch=arch,smoke=smoke,result=result,paths=paths,placement=placement,
        raw_sha256=base.sha256(output/'durations.json'),
        host_window_s=raw['host_window_s'],probe_cpu_s=sum(c['probe_cpu_ns'] for c in raw['cpus'])/1e9,
        scope='Host vCPU-thread CPU time, selected function entry to RET, explicit guest markers; callback time subtracted; residual instrumentation overhead remains.')
    base.write_json(output/'summary.json',summary)
    base.write_json(output/'status.json',dict(state='complete',arch=arch,result=result))
    print(json.dumps(dict(arch=arch,result=result,paths=[{k:p[k] for k in ('path','completed','mean_cpu_us','cpu_ns','self_cpu_ns')} for p in paths])),flush=True)


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--arch',choices=flame.SOURCES,required=True)
    parser.add_argument('--plugin',type=Path,required=True)
    parser.add_argument('--prior',type=Path,default=ROOT/'venuos/logs/irq-chain-20261129/prior-stacks-v2.json')
    parser.add_argument('--smoke',action='store_true')
    args=parser.parse_args()
    run(args.output.resolve(),args.arch,args.plugin.resolve(),json.loads(args.prior.read_text()),args.smoke)


if __name__=='__main__':main()
