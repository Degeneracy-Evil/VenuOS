"""Collect finalized sparse64 experiment and its real assertion/ABI checks."""
from pathlib import Path
import argparse,gzip,hashlib,io,json,shutil,tarfile,re,difflib
p=argparse.ArgumentParser()
p.add_argument('study',type=Path);p.add_argument('out',type=Path);a=p.parse_args()
d=a.study.resolve();s=d/'inode-sparse';out=a.out;out.mkdir(parents=True,exist_ok=True)
def copy(f,name=None):
 target=out/(name or f.name);target.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(f,target)
def gz(f,name):
 target=out/name;target.parent.mkdir(parents=True,exist_ok=True);target.write_bytes(gzip.compress(f.read_bytes(),mtime=0))
def load(f):return json.loads(f.read_text())
for f,name in [(s/'registration.json','registration.json'),(s/'assessment.json','assessment.json'),(s/'layout.json','layout.json'),(s/'kernel/frozen.json','frozen.json'),(s/'primary/comparison.json','primary.json'),(s/'assess.py','replay/assess.py'),(s/'verify.sh','replay/verify.sh'),(s/'archive.py','replay/archive.py')]:copy(f,name)
gz(s/'source.patch','source.patch.gz')
source=(s/'green-file.rs').read_text()
before='Err(_) => cell.get().map(Box::as_ref).ok_or(StarryError::NoMemory),';after='Err(_) => Err(StarryError::NoMemory),'
assert source.count(before)==1
rel='os/StarryOS/kernel/src/mm/aspace/backend/file.rs'
diff=''.join(difflib.unified_diff(source.splitlines(keepends=True), source.replace(before,after).splitlines(keepends=True),fromfile='a/'+rel,tofile='b/'+rel))
(out/'replay/red.patch.gz').write_bytes(gzip.compress(diff.encode(),mtime=0))
for arch in ['riscv64','loongarch64']:
 cp=lambda source,dest:shutil.copyfile(source,dest)
 cp(d.parent/f'team-merge-20261203/mm/ktest-{arch}.toml',out/f'replay/ktest-{arch}.toml')
(out/'replay/commands.json').write_text(json.dumps(dict(source='Use b3c9a40b855abe88208d8c6a442fa6628a5ea56b + source.patch.gz. Make a private checkout and install separate Alpine raw images in target/axbuild/rootfs/rootfs-ARCH-alpine.img before reuse.',red='In a separate candidate checkout additionally apply replay/red.patch.gz (always propagate allocation failure even after a racing publication). Use the identical RV QEMU command. Require the named sparse_file_shard_retries_oom_and_retains_concurrent_publication panic with text allocation failure after competing publication must reuse the existing group: NoMemory.',command='cargo xtask ktest qemu -p starry-kernel --test axtest_kernel --profile release --arch ARCH --config venuos/configs/build-ARCH-qemu-private-read-around-minshall.toml --qemu-config ABSOLUTE_PATH/replay/ktest-ARCH.toml',green='On candidate source without the additional red.patch, run both riscv64 and loongarch64 and require the named AXTEST_CASE status=pass, all kernel tests pass, no skipped tests.'),indent=2)+'\n')
logs={}
for tag in ['red-rv','green-rv','green-la']:
 f=s/f'validation/{tag}.log';text=f.read_text(errors='replace')
 name='sparse_file_shard_retries_oom_and_retains_concurrent_publication'
 assert name in text
 if tag=='red-rv': assert 'allocation failure after competing publication must reuse the existing group' in text and 'all QEMU execution units passed' not in text
 else:
  assert re.search(r'AXTEST_CASE status=pass[^\n]*name='+name,text) and '[axtest] all QEMU execution units passed' in text
 logs[tag]={'summary':re.findall(r'AXTEST_SUMMARY pass=\d+ fail=\d+ skip=\d+ total=\d+',text),'sha256':hashlib.sha256(f.read_bytes()).hexdigest()}
 gz(f,f'validation/{tag}.log.gz')
stats=load(s/'assessment.json')
assert not stats['sparse_memory_native_gate']
(out/'decision.json').write_text(json.dumps(dict(outcome='Keep sparse64 as a measured alternative. It resolves the retained-Weak and 256 single-page footprint, with higher native cost than the fixed64 comparison. The pre-registered 5% ceiling failed for 8 workers on both same-file modes. The separate direct production checks in file-domain-sparse-production-20261203 passed their one-worker, split-file, shared-inode and overlapping-page gates. Its small one-crate Cargo comparison had a median +1.10%. Fixed64 and sparse64 therefore each have an independent complete BuildStorm exploratory pair scheduled.',kernel_tests=logs,more='Use the predecessor file-domain-capacity-20261203 exact memory fixture, and file-domain-contention-20261203 replay/paired.py with the same open8 fixture for native times. Rebuild by applying the archived patch to b3c9a40b855abe88208d8c6a442fa6628a5ea56b and using the original private-read-around-minshall RV64 release config. The native comparison does not include test-only gates or histograms.'),indent=2)+'\n')
folders=[s/'primary',*(d/'inode-memory').glob('sparse64-*-*')]
with tarfile.open(out/'serial.tar.xz','w:xz',preset=1) as tf:
 for folder in sorted(folders):
  for f in sorted(folder.rglob('*')):
   if f.name not in {'console.log','inputs.json','placement.json','cmd.txt','result.json'}:continue
   b=f.read_bytes();ti=tarfile.TarInfo(str(f.relative_to(d)));ti.mode=0o644;ti.size=len(b);tf.addfile(ti,io.BytesIO(b))
with tarfile.open(out/'serial.tar.xz') as tf:assert sum(x.name.endswith('console.log') for x in tf)==12
