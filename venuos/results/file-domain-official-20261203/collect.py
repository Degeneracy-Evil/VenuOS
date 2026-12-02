from pathlib import Path
import argparse,gzip,hashlib,io,json,tarfile,shutil
p=argparse.ArgumentParser();p.add_argument('study',type=Path);p.add_argument('out',type=Path);p.add_argument('--arm',choices=('fixed64','sparse64','both'),default='both');a=p.parse_args()
d=a.study.resolve();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
def cp(f,q):
 q.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(f,q)
for arm,dirname in [('fixed64','inode-capacity-official'),('sparse64','inode-sparse-official')]:
 if a.arm not in ('both',arm):continue
 s=d/dirname;dst=out/arm;dst.mkdir(exist_ok=True)
 cp(s/'registration.json',dst/'registration.json')
 if (s/'resource-note.json').is_file():cp(s/'resource-note.json',dst/'resource-note.json')
 if (s/'deferred').exists():
  cp(s/'deferred',dst/'deferred.txt');continue
 data=json.loads((s/'results.json').read_text());assert sorted(data['arms'])==['candidate','control']
 cp(s/'results.json',dst/'results.json')
 if arm=='fixed64':
  vd=dst/'validation';vd.mkdir(exist_ok=True)
  for arch in ['riscv64','loongarch64']:
   src=s/f'ktest-fixed-{arch}.log';text=src.read_text(errors='replace')
   assert 'all QEMU execution units passed' in text and 'name=independent_file_backends_share_page_object' in text and 'name=evicting_file_page_rejects_publication_as_retry' in text
   (vd/(arch+'.log.gz')).write_bytes(gzip.compress(src.read_bytes(),mtime=0))
 cp(s/'run.py',dst/'original-run.py')
 logs=[]
 for label in ['candidate','control']:
  f=s/f'pair1-{label}';j=data['arms'][label];r=f/'rv64-1'
  assert hashlib.sha256((r/'console.log').read_bytes()).hexdigest()==j['serial_sha256']
  assert json.loads((f/'cache-precondition.json').read_text())['remaining_bytes']==0
  assert json.loads((r/'affinity.json').read_text())['vcpu_cpus']==list(range(120,136,2))
  for k in ['manifest.json','screen-result.json','cache-precondition.json']:
   cp(f/k,dst/label/k)
  cp(s/f'frozen-{label}/manifest.json',dst/label/'frozen.json')
  for k in ['judge.txt','cmd.txt','affinity.json','host.tsv','guest-command.txt','console.log']:
   source=r/k
   if source.exists():logs.append((source,label+'/'+k))
 with tarfile.open(dst/'original-records.tar.xz','w:xz',preset=1) as tf:
  for f,n in logs:
   b=f.read_bytes();i=tarfile.TarInfo(n);i.size=len(b);i.mode=0o644;tf.addfile(i,io.BytesIO(b))
cp(Path(__file__).resolve(),out/'collect.py')
cp(d/'inode-capacity-official/expansion.json',out/'expansion.json')
write=dict(workload='Complete original RV64 BuildStorm 8 vCPUs/8GiB with competition QEMU, untouched official BuildStorm guest script and public self-check judge, not the one-crate screen. Each candidate has its own preceding cold production run.',interpretation='Each independently timed two-boot pair is exploratory. Compare elapsed_s ratios and scores separately. Raw checksummed serial and individual judge rows retained.',runtime='The measured kernels use b3c9a40b plus each archived patch. Product candidate d788ac4c34cd6a45d38008f8349a9f26b142c857 is the identical sparse64 file.rs on a different team baseline, 31ec9c070ef43d7a16e0561149480e76a08e5d76; the full base differences were not timed in these pairs.')
(out/'scope.json').write_text(json.dumps(write,indent=2)+'\n')
