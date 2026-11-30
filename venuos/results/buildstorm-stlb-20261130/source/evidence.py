#!/usr/bin/env python3
"""Audit completed runs and archive small evidence after every VM has exited."""
import argparse
import ast
import gzip
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--output', required=True, type=Path)
parser.add_argument('--archive', required=True, type=Path)
args = parser.parse_args()
out, archive = args.output.resolve(), args.archive.resolve()
here = Path(__file__).resolve().parent
root = here.parents[2]
read = lambda p: json.loads(p.read_text())
sha = lambda p: hashlib.file_digest(p.open('rb'),'sha256').hexdigest()
spec = importlib.util.spec_from_file_location('driver',here/'run.py')
driver = importlib.util.module_from_spec(spec)
spec.loader.exec_module(driver)
prepared = read(out/'prepared.json')
source_audit=read(out/'source-copy-audit.json')
assert source_audit['passed'] and source_audit['changed_files']==['target/loongarch/tcg/csr_helper.c']
helper=Path(source_audit['original'])/'target/loongarch/tcg/csr_helper.c'
assert sha(helper)==source_audit['original_helper_sha256']
builds=read(out/'qemu-builds.json')
assert sha(out/'qemu-source/target/loongarch/tcg/csr_helper.c')==builds['helper_after_sha256']
assert (here/'qemu-stlbps.patch').read_text()==builds['patch']
assert read(out/'status.json')['state']=='complete'
rows = read(out/'completed.json')
assert len(rows)==18 and all(row['passed'] for row in rows)
assert read(out/'preflight.json')['passed']
for p in here.glob('*.py'):
    ast.parse(p.read_text(),filename=str(p))
for path,digest in prepared['sources'].items():
    assert sha(root/path)==digest,path
for variant,arches in prepared['qemus'].items():
    for arch,meta in arches.items():
        assert sha(Path(meta['path']))==meta['sha256']
for arch,systems in prepared['inputs'].items():
    for system,meta in systems.items():
        driver.common.base.verify_kernel_files(Path(meta['directory'])/'assets'/arch,meta['manifest']['assets'][arch])
        original_qemu=Path(meta['manifest']['assets'][arch]['qemu'])
        assert sha(original_qemu)==meta['manifest']['assets'][arch]['qemu_sha256']
    image=prepared['images'][arch]
    assert sha(Path(image['path']))==image['sha256']
    assert sha(Path(image['original']))==image['sha256']
firmware=Path('/home/wzy/opt/qemu-10.0.2/share/qemu/opensbi-riscv64-generic-fw_dynamic.bin')
assert sha(firmware)==prepared['rv_firmware_sha256']
for row in rows:
    arch,system,variant=row['arch'],row['system'],row['variant']
    run=out/f"{arch}-{variant}-{system}-{row['sample']}"
    actual=read(run/'qemu-actual.json');argv=actual['args']
    assert actual['qemu_sha256']==prepared['qemus'][variant][arch]['sha256']
    assert not set(argv).intersection(('-gdb','-plugin','-icount','-d'))
    assert argv[argv.index('-smp')+1]=='12' and argv[argv.index('-m')+1]=='8G'
    assert argv[argv.index('-cpu')+1]==('rv64,svvptc=on' if arch=='rv64' else 'la464')
    assert any('snapshot=on' in value and prepared['images'][arch]['path'] in value for value in argv)
    expected=prepared['inputs'][arch][system]['manifest']['assets'][arch]['kernel_sha256']
    assert actual['efi_sha256' if system=='venuos' and arch=='la64' else 'kernel_sha256']==expected['starryos.bin' if system=='venuos' else 'linux.kernel']
    if system=='venuos' and arch=='rv64':assert actual['initrd_sha256']==expected['starryos.initramfs.cpio']
    if system=='venuos' and arch=='la64':
        assert actual['firmware_sha256']==expected['code.fd']
        assert actual['vars_before_sha256']==expected['vars-template.fd']
    affinity=read(run/'affinity.json')
    assert affinity['vcpu_cpus']==list(range(90,114,2)) and affinity['emulator_cpus']==[114,116]
    assert read(run/'cache-precondition.json')['remaining_bytes']==0
    assert read(run/'process.json')['returncode']==0
    assert not Path('/proc',str(affinity['qemu_pid'])).exists()
    if arch=='rv64' and system=='venuos':
        assert (run/'console.log').read_text(errors='replace').count('RISC-V Svvptc new-PTE visibility: enabled')==1
for variant,system,expected in [('control','linux',12),('fixed','linux',14),('fixed','venuos',12)]:
    state=read(out/f'preflight-{variant}-{system}'/'host-state.json')
    assert state['passed'] and len(state['cpus'])==12
    assert all(c['stlbps']==expected for c in state['cpus'])
for path in out.rglob('affinity.json'):
    if any(part in ['qemu-source','qemu-build'] for part in path.parts):
        continue
    pid=read(path).get('qemu_pid')
    assert pid is not None and not Path('/proc',str(pid)).exists(),str(path)
assert not any(p.endswith('.rs') or p=='Cargo.lock' for p in subprocess.check_output(
    ['git','diff','--name-only'],cwd=root,text=True).splitlines())
audit=dict(passed=True,native_runs=18,read_only_boot_checks=3,all_vcpus_verified=12,
           harness_interrupted_attempts=2,rom_path_startup_failures=1,
           official_original_and_private_images_unchanged=True,original_qemus_unchanged=True,
           source_guards_match=True,no_kernel_source_changes=True,
           scope='LA64 matched local builds; unchanged official RV64; no debugger/profiling in native timers. '
                 'ROM-path startup failure and command-echo sentinel interruption retained separately. '
                 'The valid Linux prefix was preserved across the documented driver correction.')
(out/'final-audit.json').write_text(json.dumps(audit,indent=2)+'\n')
archive.mkdir(parents=True,exist_ok=False)
compression={}
def save(p,target):
    dest=archive/target
    dest.parent.mkdir(parents=True,exist_ok=True)
    data=p.read_bytes()
    if p.suffix in ['.log','.tsv','.txt']:
        dest=dest.with_suffix(dest.suffix+'.gz')
        dest.write_bytes(gzip.compress(data,mtime=0))
        compression[str(target)]=dict(path=str(dest.relative_to(archive)),decoded_bytes=len(data),decoded_sha256=hashlib.sha256(data).hexdigest())
    else:dest.write_bytes(data)
for p in here.iterdir():
    if p.is_file():save(p,Path('source')/p.name)
for p in out.iterdir():
    if p.is_file() and p.suffix in ['.json','.log']:save(p,Path('checks')/p.name)
    elif p.is_dir() and p.name.startswith(('la64-','rv64-','preflight-','failed-')):
        for q in p.rglob('*'):
            if q.is_file() and not q.is_symlink() and q.suffix in ['.json','.log','.txt','.tsv','.toml']:
                save(q,Path('checks')/q.relative_to(out))
(archive/'compression-index.json').write_text(json.dumps(compression,indent=2)+'\n')
hashes={str(p.relative_to(archive)):sha(p) for p in sorted(archive.rglob('*')) if p.is_file()}
(archive/'sha256.json').write_text(json.dumps(hashes,indent=2)+'\n')
print('AUDITED AND ARCHIVED',len(hashes)+1,'files')
