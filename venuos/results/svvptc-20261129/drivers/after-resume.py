from pathlib import Path
import datetime,json,os,subprocess,time
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
TIMING=HERE/'timing-continuation';env=os.environ.copy();env.update(DWARF='1',BACKTRACE='1',VENUOS_TIMING_DIR=str(TIMING))
def state(value,**extra):
 (HERE/'after-resume-state.json').write_text(json.dumps(dict(state=value,pid=os.getpid(),updated=datetime.datetime.now().astimezone().isoformat(),**extra),indent=2)+'\n')
try:
 state('waiting',step='timing-continuation')
 while True:
  status=json.loads((TIMING/'status.json').read_text()) if (TIMING/'status.json').exists() else {}
  if status.get('state')=='failed':raise RuntimeError('resumed timing failed; preserve attempts and inspect before any further measurements')
  if status.get('state')=='complete':break
  time.sleep(1)
 for label,command in [
  ('linux-current',['python3',str(HERE/'linux-current.py')]),
  ('count-full-on',['python3',str(HERE/'count-full.py'),'--source',str(HERE/'candidate'),'--svvptc','on','--system','venuos','--output',str(HERE/'count-full-on'),'--plugin',str(ROOT/'venuos/logs/mmu-instructions-20261129/mmu-instructions.so')])
 ]:
  state('running',step=label,command=command)
  with (HERE/(label+'.log')).open('w') as log:subprocess.run(command,cwd=ROOT,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
 state('complete')
except BaseException as error:
 state('failed',error=repr(error));raise
