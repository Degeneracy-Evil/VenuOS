from pathlib import Path
import json,hashlib,subprocess,tempfile
def sha(p):
 with p.open('rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
d=Path(__file__).resolve().parent;p=d/'template.img';base=sha(p);assert base==json.loads((d.parent/'inode-open8/image.json').read_text())['files']['disk.img']
cmd=['rm /shared-mm',f'write {d/"shared-mm"} /shared-mm','set_inode_field /shared-mm mode 0100755'];(d/'image.commands').write_text('\n'.join(cmd)+'\n')
with (d/'image.log').open('w') as f:subprocess.run(['debugfs','-w','-f',d/'image.commands',p],check=True,stdout=f,stderr=f)
with tempfile.TemporaryDirectory(dir=d) as t:
 out=Path(t)/'file';subprocess.run(['debugfs','-R',f'dump /shared-mm {out}',p],check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL);assert sha(out)==sha(d/'shared-mm')
(d/'image.json').write_text(json.dumps({'base':base,'probe_source':sha(d/'probe.c'),'files':{'disk.img':sha(p),'shared-mm':sha(d/'shared-mm')}},indent=2)+'\n')
