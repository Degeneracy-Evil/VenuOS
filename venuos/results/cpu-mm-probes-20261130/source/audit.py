#!/usr/bin/env python3
"""Verify completed native inputs, actual launch bytes and process cleanup."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tomllib

HERE=Path(__file__).resolve().parent;ROOT=HERE.parents[2]
parser=argparse.ArgumentParser(description=__doc__)
parser.add_argument('--output',type=Path,required=True)
args=parser.parse_args();out=args.output.resolve()
read=lambda p:json.loads(p.read_text())
def sha(path):
    with Path(path).open('rb') as stream:return hashlib.file_digest(stream,'sha256').hexdigest()
plan=read(out/'matrix-default.json');prepared=read(out/'prepared.json')
assert plan['state']=='complete' and len(plan['completed'])==12
completed=list(plan['completed'])
supplement=out/'nohuge-rv64.json'
if supplement.exists():
    control=read(supplement);assert control['state']=='complete' and len(control['completed'])==6
    completed.extend(control['completed'])
for path,digest in prepared['sources'].items():assert sha(ROOT/path)==digest,path
kernel_diff=subprocess.check_output(['git','diff','HEAD','--','*.rs','os/StarryOS/kernel/Cargo.toml'],cwd=ROOT)
assert not kernel_diff
rows=[]
for name in completed:
    directory=Path(name);result=read(directory/'results.json');command=read(directory/'command.json');actual=read(directory/'qemu-actual.json');affinity=read(directory/'affinity.json')
    assert result['passed'] and len(result['rows'])==34
    arch,system=result['arch'],result['system'];asset=prepared['inputs'][arch][system]['manifest']['assets'][arch]
    assert actual['qemu_sha256']==asset['qemu_sha256']==sha(actual['qemu'])
    argv=actual['args']
    assert argv[argv.index('-smp')+1]=='12' and argv[argv.index('-m')+1]=='8G'
    assert '-plugin' not in argv and '-gdb' not in argv and '-icount' not in argv
    assert argv[argv.index('-cpu')+1]==('rv64,svvptc=on' if arch=='rv64' else 'la464')
    assert any('snapshot=on' in arg and prepared['images'][arch]['path'] in arg for arg in argv)
    assert affinity['vcpu_cpus']==list(range(90,114,2)) and affinity['emulator_cpus']==[114,116]
    assert affinity['node']==1
    if system=='venuos':
        qemu=tomllib.loads((directory/'qemu.toml').read_text());guest=qemu['shell_check_steps'][0]['shell_cmd']
        assert actual['kernel_sha256' if arch=='rv64' else 'efi_sha256']==asset['kernel_sha256']['starryos.bin']
        if arch=='rv64':
            assert actual['initrd_sha256']==asset['kernel_sha256']['starryos.initramfs.cpio']
            assert 'RISC-V Svvptc new-PTE visibility: enabled' in (directory/'console.log').read_text(errors='replace')
        else:
            assert actual['firmware_sha256']==asset['kernel_sha256']['code.fd']
            assert actual['vars_before_sha256']==asset['kernel_sha256']['vars-template.fd']
    else:
        guest=command['command'][command['command'].index('--cmd')+1]
        assert actual['kernel_sha256']==asset['kernel_sha256']['linux.kernel']
    prefix='/bin/busybox taskset -c 0' if arch=='rv64' else '/glibc/busybox taskset 1'
    assert f'{prefix} /venuos-micro {result["sample"]} 4 {result["policy"]} all' in guest
    assert read(directory/'process.json')['returncode']==0
    assert read(directory/'cache-precondition.json')['remaining_bytes']==0
    spans=read(directory/'events.json')
    metadata=next(json.loads(e['line'].split(' ',1)[1]) for e in spans if e['line'].startswith('MICRO_META '))
    assert metadata['cpu']==0 and metadata['scale']==4 and metadata['policy']==result['policy']
    pid=affinity['qemu_pid'];process=Path('/proc')/str(pid)
    if process.exists():
        try:
            state=(process/'stat').read_text().split(') ',1)[1][0]
            owned=prepared['images'][arch]['path'].encode() in (process/'cmdline').read_bytes()
            assert not owned or state=='Z',('completed QEMU still running',pid)
        except FileNotFoundError:pass
    rows.append(dict(run=directory.name,passed=True,page_size=metadata['page_size'],actual_qemu_sha256=actual['qemu_sha256']))
for arch,info in prepared['images'].items():
    assert sha(info['path'])==info['sha256'],('private image changed',arch)
    assert sha(info['original'])==info['original_sha256'],('official image changed',arch)
    assert sha(prepared['binaries'][arch]['path'])==prepared['binaries'][arch]['sha256']
result=dict(passed=True,native_runs=len(rows),measurement_rows=len(rows)*34,rows=rows,source_guards_match=True,no_kernel_source_changes=True,private_and_official_image_hashes_unchanged=True,probe_binary_hashes_match=True,scope='All controlled pre-exec-pinned native runs, including the optional RV64 THP control. Superseded/calibration runs are excluded without deleting their records. Exact guest workload is identical per ISA; OS boot paths differ explicitly.')
(out/'final-audit.json').write_text(json.dumps(result,indent=2)+'\n');print('AUDIT PASSED',len(rows),'native runs,',len(rows)*34,'measurement rows')
