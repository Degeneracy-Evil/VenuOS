from pathlib import Path
import datetime,json,os,subprocess
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
env=os.environ.copy();env.update(DWARF='1',BACKTRACE='1')
steps=[
 ('competition-runtime',['python3',str(HERE/'finish-runtime.py')]),
 ('count-short',['python3',str(HERE/'count-short.py')]),
 ('timing',['python3','venuos/scripts/svvptc-experiment.py','--source',str(HERE/'candidate'),'--output',str(HERE/'timing'),'--reference','venuos/results/buildstorm-linux-20261127.json']),
 ('linux-current',['python3',str(HERE/'linux-current.py')]),
 ('count-full-on',['python3',str(HERE/'count-full.py'),'--source',str(HERE/'candidate'),'--svvptc','on','--system','venuos','--output',str(HERE/'count-full-on'),'--plugin',str(ROOT/'venuos/logs/mmu-instructions-20261129/mmu-instructions.so')]),
]
def state(value,**extra):
 (HERE/'measurement-state.json').write_text(json.dumps(dict(state=value,pid=os.getpid(),updated=datetime.datetime.now().astimezone().isoformat(),**extra),indent=2)+'\n')
try:
 for label,command in steps:
  state('running',step=label,command=command)
  with (HERE/(label+'.log')).open('w') as log:subprocess.run(command,cwd=ROOT,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
 state('complete')
except BaseException as error:
 state('failed',step=label,error=repr(error));raise
