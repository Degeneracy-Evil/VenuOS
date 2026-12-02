from pathlib import Path
import datetime,json,subprocess,os,sys
ROOT=Path('/home/wzy/Venuos');D=ROOT/'venuos/logs/hotspot-audit-20261201';RUN=ROOT/'venuos/experiments/hotspot-audit/run.py'
source=(D/'diagnostic.patch').read_bytes();assert subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)==source
paths=json.loads((D/'plan.json').read_text())['source_backups'];modified={p:(ROOT/p).read_bytes() for p in paths};rows=[]
def save(state,**extra):(D/'resume-pipeline-state.json').write_text(json.dumps(dict(state=state,steps=rows,pid=os.getpid(),updated=datetime.datetime.now().astimezone().isoformat(),**extra),indent=2)+'\n')
def run(label,cmd):
 assert subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)==source
 cmd=list(map(str,cmd));save('running',step=label,command=cmd)
 with (D/(label+'.log')).open('w') as f:r=subprocess.run(cmd,cwd=ROOT,stdout=f,stderr=subprocess.STDOUT)
 rows.append(dict(label=label,command=cmd,returncode=r.returncode));save('running',step=label)
 if r.returncode:raise RuntimeError((label,r.returncode))
try:
 run('matrix-resume',[sys.executable,RUN,'--output',D/'runs','resume'])
 run('analyze',[sys.executable,RUN.with_name('analyze.py'),'--output',D])
 run('clippy',['cargo','xtask','clippy','--package','starry-kernel','--package','venuos-fault-metrics'])
 save('complete')
except BaseException as error:save('failed',error=repr(error));raise
finally:
 for path in paths:
  assert (ROOT/path).read_bytes()==modified[path],path
  (ROOT/path).write_bytes((D/'original'/path).read_bytes())
 assert not subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)
 print('PRODUCTION_RUST_RESTORED',flush=True)
