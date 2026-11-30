#!/usr/bin/env python3
"""Audit the native inputs and independent STLB controls, then archive small files."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import shutil
import struct
import subprocess

HERE=Path(__file__).resolve().parent;ROOT=HERE.parents[2]
parser=argparse.ArgumentParser(description=__doc__);parser.add_argument('--output',type=Path,required=True);parser.add_argument('--destination',type=Path,required=True)
args=parser.parse_args();out=args.output.resolve();dest=args.destination.resolve();read=lambda p:json.loads(p.read_text())
def sha(p):
    with p.open('rb') as stream:return hashlib.file_digest(stream,'sha256').hexdigest()
prepared=read(out/'prepared.json');summary=read(out/'summary.json');treatment=read(out/'treatment-summary.json')
assert summary['native_runs']==12 and summary['native_measurements']==420 and len(treatment['snapshots'])==6
for path,digest in prepared['sources'].items():assert sha(ROOT/path)==digest,path
for path,digest in read(out/'driver-sources.json').items():assert sha(ROOT/path)==digest,path
assert not subprocess.check_output(['git','diff','HEAD','--','*.rs','Cargo.lock'],cwd=ROOT)
for arch,info in prepared['images'].items():
    for path_key,hash_key in [('path','sha256'),('parent','parent_sha256'),('original','original_sha256')]:assert sha(Path(info[path_key]))==info[hash_key],info[path_key]
    binary=Path(prepared['binaries'][arch]['path']);assert sha(binary)==prepared['binaries'][arch]['sha256']
    data=binary.read_bytes();assert data[:6]==b'\x7fELF\x02\x01';assert struct.unpack_from('<H',data,18)[0]==(243 if arch=='rv64' else 258)
    offset=struct.unpack_from('<Q',data,32)[0];size,count=struct.unpack_from('<HH',data,54)
    assert all(struct.unpack_from('<I',data,offset+i*size)[0]!=3 for i in range(count))
    for system in ['venuos','linux']:
        asset=prepared['inputs'][arch][system]['manifest']['assets'][arch]
        assert sha(Path(asset['qemu']))==asset['qemu_sha256']
for p in Path('/proc').iterdir():
    if not p.name.isdigit():continue
    try:
        cmd=(p/'cmdline').read_bytes();exe=cmd.split(b'\0',1)[0]
        assert not (exe.endswith((b'qemu-system-riscv64',b'qemu-system-loongarch64')) and str(out).encode() in cmd),('owned emulator remains',p.name)
    except (FileNotFoundError,ProcessLookupError,PermissionError):pass
diagnostics=[out/'observe/la64-linux-1',out/'observe/la64-venuos-1']+[out/row['run'] for row in treatment['snapshots']]
probe=Path(prepared['binaries']['la64']['path']).read_bytes()
for path in diagnostics:
    result=read(path/'results.json');assert result['passed'] and len(result['rows'])==35
    assert read(path/'process.json')['returncode']==0 and read(path/'observer-status.json')['passed']
    launch=read(path/'qemu-actual.json');asset=prepared['inputs']['la64'][result['system']]['manifest']['assets']['la64'];argv=launch['args']
    assert launch['qemu_sha256']==asset['qemu_sha256'] and '-gdb' in argv and '-plugin' not in argv
    assert argv[argv.index('-smp')+1]=='12' and argv[argv.index('-m')+1]=='8G'
    assert launch['kernel_sha256' if result['system']=='linux' else 'efi_sha256']==asset['kernel_sha256']['linux.kernel' if result['system']=='linux' else 'starryos.bin']
    affinity=read(path/'affinity.json');assert affinity['vcpu_cpus']==list(range(90,114,2)) and affinity['emulator_cpus']==[114,116]
    assert read(path/'cache-precondition.json')['remaining_bytes']==0
    state=read(path/'host-snapshot.json');assert 'error' not in state
    if (path/'stlb-treatment.json').exists():
        assignment=read(path/'stlb-treatment.json');assert assignment['passed'] and assignment['valid_stlb_entries_before']==0
        observer=read(path/'treatment-observer-passed.json');assert observer['passed'] and observer['all_pauses_before_timers']
        ps=assignment['after'];assert state['csr']['CSR_STLBPS']==ps
        if ps==14:
            assert state['architectural_target_coverage']==256
            assert all(e['index']<2048 and e['ps']==14 for e in state['architectural_tlb'])
        else:assert all(e['index']>=2048 and e['ps']==14 for e in state['architectural_tlb'])
    else:
        config=read(path/'guest-snapshot.json');pc=config['pc'];live=bytes.fromhex(config['live_code'])
        offset=struct.unpack_from('<Q',probe,32)[0];size,count=struct.unpack_from('<HH',probe,54);matched=False
        for i in range(count):
            ph=offset+i*size;kind=struct.unpack_from('<I',probe,ph)[0];fileoff,va=struct.unpack_from('<QQ',probe,ph+8);length=struct.unpack_from('<Q',probe,ph+32)[0]
            if kind==1 and va<=pc and pc+len(live)<=va+length:
                assert probe[fileoff+pc-va:fileoff+pc-va+len(live)]==live;matched=True
        assert matched and state['csr']['pc']==pc
write=lambda p,data:p.write_text(json.dumps(data,indent=2)+'\n')
write(out/'final-audit.json',dict(passed=True,native_runs=12,native_measurements=420,read_only_snapshot_runs=2,register_control_runs=6,diagnostic_functional_measurements=280,source_guards_match=True,official_parent_and_private_images_unchanged=True,no_kernel_source_changes=True,static_identical_binary_per_isa=True,diagnostic_qemu_bytes_identical_to_official=True,guest_code_identity_verified=True,all_owned_emulators_exited=True,scope='Native data, debugger-affected read-only snapshots and paired register controls are separate. STLB treatment changes only CPU0 CSR_STLBPS before all case timers; no QEMU/kernel files are patched.'))
dest.mkdir(parents=True)
for p in sorted(out.rglob('*')):
    if not p.is_file() or p.is_symlink():continue
    relative=p.relative_to(out)
    if p.suffix not in ('.json','.log','.py','.c','.toml','.commands') and p.name!='table.md':continue
    q=dest/'checks'/relative;q.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(p,q)
for p in sorted(HERE.iterdir()):
    if p.is_file() and p.suffix in ('.py','.c'):
        q=dest/'source'/p.name;q.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(p,q)
for arch in ['rv64','la64']:
    for system in ['venuos','linux']:
        q=dest/'inputs'/f'{arch}-{system}-manifest.json';q.parent.mkdir(parents=True,exist_ok=True)
        shutil.copyfile(Path(prepared['inputs'][arch][system]['directory'])/'manifest.json',q)
compressed={}
for p in sorted(dest.rglob('*')):
    if p.is_file() and p.suffix=='.log':
        data=p.read_bytes();q=p.with_name(p.name+'.gz');q.write_bytes(gzip.compress(data,mtime=0));compressed[str(p.relative_to(dest))]=dict(path=str(q.relative_to(dest)),decoded_bytes=len(data),decoded_sha256=hashlib.sha256(data).hexdigest());p.unlink()
write(dest/'compression-index.json',compressed);write(dest/'sha256.json',{str(p.relative_to(dest)):sha(p) for p in sorted(dest.rglob('*')) if p.is_file()})
print('AUDITED AND ARCHIVED',len(list(dest.rglob('*'))),'entries')
