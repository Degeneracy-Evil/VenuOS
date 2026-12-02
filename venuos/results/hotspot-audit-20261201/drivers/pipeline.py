from pathlib import Path
import datetime,json,os,subprocess,sys
ROOT=Path('/home/wzy/Venuos');D=ROOT/'venuos/logs/hotspot-audit-20261201';RUN=ROOT/'venuos/experiments/hotspot-audit/run.py';FREEZE=ROOT/'venuos/experiments/fault-publication/run.py'
rows=[];source=subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT);assert source==(D/'diagnostic.patch').read_bytes()
paths=json.loads((D/'plan.json').read_text())['source_backups'];modified={p:(ROOT/p).read_bytes() for p in paths}
def save(state,**extra):(D/'pipeline-state.json').write_text(json.dumps(dict(state=state,steps=rows,pid=os.getpid(),updated=datetime.datetime.now().astimezone().isoformat(),**extra),indent=2)+'\n')
def run(label,command):
 assert subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)==source
 command=list(map(str,command));save('running',step=label,command=command)
 print(label,flush=True)
 with (D/(label+'.log')).open('w') as f:r=subprocess.run(command,cwd=ROOT,stdout=f,stderr=subprocess.STDOUT)
 rows.append(dict(label=label,command=command,returncode=r.returncode));save('running',step=label)
 if r.returncode:raise RuntimeError((label,r.returncode))
try:
 for arch,full in [('rv64','riscv64'),('la64','loongarch64')]:
  config=RUN.parent/('build-'+full+'-metrics.toml')
  run('build-'+arch,['cargo','xtask','starry','build','--arch',full,'-c',config])
  run('freeze-'+arch,[sys.executable,FREEZE,'--output',D/'kernels'/arch,'freeze','--arch',arch,'--config',config])
 run('prepare',[sys.executable,RUN,'--output',D/'runs','prepare','--kernels',D/'kernels','--images-from',ROOT/'venuos/logs/fault-publication-20261130/detail'])
 run('matrix',[sys.executable,RUN,'--output',D/'runs','matrix'])
 run('clippy',['cargo','xtask','clippy','--package','starry-kernel','--package','venuos-fault-metrics'])
 save('complete')
except BaseException as error:save('failed',error=repr(error));raise
finally:
 for path in paths:
  assert (ROOT/path).read_bytes()==modified[path],('source changed outside pipeline',path)
  (ROOT/path).write_bytes((D/'original'/path).read_bytes())
 assert not subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)
 print('PRODUCTION_RUST_RESTORED',flush=True)
