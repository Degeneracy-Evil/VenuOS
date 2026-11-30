#!/usr/bin/env python3
"""Audit immutable inputs and archive small evidence after all measured VMs exit."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import shutil
import subprocess

HERE = Path(__file__).resolve().parent; ROOT = HERE.parents[2]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--output',type=Path,required=True)
parser.add_argument('--destination',type=Path,required=True)
args = parser.parse_args(); out = args.output.resolve(); dest = args.destination.resolve()
read = lambda p: json.loads(p.read_text())
def sha(p):
    with p.open('rb') as stream: return hashlib.file_digest(stream,'sha256').hexdigest()
prepared = read(out/'prepared.json'); plan = read(out/'matrix.json')
assert plan['state'] == 'complete' and len(plan['completed']) == 12
assert (out/'summary.json').exists()
for name,digest in prepared['sources'].items(): assert sha(ROOT/name) == digest,name
assert not subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)
for arch,info in prepared['images'].items():
    for path_key,hash_key in [('path','sha256'),('original','original_sha256'),('private_source','private_source_sha256')]:
        assert sha(Path(info[path_key])) == info[hash_key],info[path_key]
    assert sha(Path(prepared['binaries'][arch]['path'])) == prepared['binaries'][arch]['sha256']
    for system in ['venuos','linux']:
        asset = prepared['inputs'][arch][system]['manifest']['assets'][arch]
        assert sha(Path(asset['qemu'])) == asset['qemu_sha256']
profiles = []
for name in ['private_rw','private_ro']:
    p = out/f'rv64-venuos-1-profile-{name}'; result = read(p/'results.json')
    assert result['passed'] and result['profile'] == name
    first = next(r for r in result['rows'] if r['case'] == name+'_first')
    assert first['ns'] < 1_800_000_000, 'profile exceeded bounded window'
    assert read(p/'process.json')['returncode'] == 0
    launch = read(p/'qemu-actual.json'); manifest = read(out/'profile-kernel/manifest.json')
    assert launch['qemu_sha256'] == prepared['inputs']['rv64']['venuos']['manifest']['assets']['rv64']['qemu_sha256']
    argv = launch['args']
    assert argv[argv.index('-smp')+1] == '12' and argv[argv.index('-m')+1] == '8G'
    assert argv[argv.index('-cpu')+1] == 'rv64,svvptc=on'
    assert not set(argv).intersection(('-gdb','-plugin','-icount'))
    assert any('snapshot=on' in a and str(p/'wrapper-inputs/rootfs-rv64.img') in a for a in argv)
    affinity = read(p/'affinity.json')
    assert affinity['vcpu_cpus'] == list(range(90,114,2)) and affinity['emulator_cpus'] == [114,116]
    assert read(p/'cache-precondition.json')['remaining_bytes'] == 0
    assert launch['kernel_sha256'] == manifest['assets']['rv64']['kernel_sha256']['starryos.bin']
    assert launch['initrd_sha256'] == manifest['assets']['rv64']['kernel_sha256']['starryos.initramfs.cpio']
    profiles.append(p.name)
for p in Path('/proc').iterdir():
    if not p.name.isdigit(): continue
    try:
        cmd = (p/'cmdline').read_bytes(); executable = cmd.split(b'\0',1)[0]
        assert not (executable.endswith((b'qemu-system-riscv64',b'qemu-system-loongarch64')) and str(out).encode() in cmd),('owned QEMU still running',p.name)
    except (FileNotFoundError,ProcessLookupError,PermissionError): pass
write = lambda p,value: p.write_text(json.dumps(value,indent=2)+'\n')
write(out/'final-audit.json',dict(passed=True,native_runs=12,native_measurements=348,diagnostic_runs=profiles,diagnostic_measurements=8,source_guards_match=True,official_private_and_parent_images_unchanged=True,no_kernel_source_changes=True,scope='Native launch checks are in analyze.py and summary.json. Diagnostic kernels add existing metrics only; their times are excluded from native ratios.'))
dest.mkdir(parents=True)
def small(directory,target):
    for p in sorted(directory.iterdir()):
        if p.is_file() and not p.is_symlink() and p.suffix in ('.json','.log','.py','.c','.toml','.commands','.patch','.md'):
            q=dest/target/p.name;q.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(p,q)
small(out,Path('checks'))
for directory in sorted(out.iterdir()):
    if directory.is_dir() and (directory/'command.json').exists():
        small(directory,Path('runs')/directory.name)
        if (directory/'wrapper-inputs').exists():
            small(directory/'wrapper-inputs',Path('runs')/directory.name/'wrapper-inputs')
small(out/'profile-kernel',Path('inputs/profile-kernel'))
for arch in ['rv64','la64']:
    for system in ['venuos','linux']:
        p=dest/'inputs'/f'{arch}-{system}-manifest.json';p.parent.mkdir(parents=True,exist_ok=True)
        shutil.copyfile(Path(prepared['inputs'][arch][system]['directory'])/'manifest.json',p)
small(HERE,Path('source'))
for name in ['run.py','qemu-wrapper.py','qemu-exec.py']:
    p=dest/'source/cpu-mm-common'/name;p.parent.mkdir(parents=True,exist_ok=True)
    shutil.copyfile(HERE.parent/'cpu-mm-probes'/name,p)
compressed={}
for p in sorted(dest.rglob('*')):
    if p.is_file() and p.suffix in ('.log','.patch'):
        data=p.read_bytes();q=p.with_name(p.name+'.gz');q.write_bytes(gzip.compress(data,mtime=0));compressed[str(p.relative_to(dest))]=dict(path=str(q.relative_to(dest)),decoded_bytes=len(data),decoded_sha256=hashlib.sha256(data).hexdigest());p.unlink()
write(dest/'compression-index.json',compressed)
write(dest/'sha256.json',{str(p.relative_to(dest)):sha(p) for p in sorted(dest.rglob('*')) if p.is_file()})
print('AUDITED and ARCHIVED',dest)
