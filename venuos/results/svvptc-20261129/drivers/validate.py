from pathlib import Path
import json,os,subprocess
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
env=os.environ.copy()
env['PATH']=str(HERE/'host-tools/root/usr/sbin')+':'+env['PATH']
env['LD_LIBRARY_PATH']=str(HERE/'host-tools/lib')+(':'+env['LD_LIBRARY_PATH'] if env.get('LD_LIBRARY_PATH') else '')
def state(phase,**fields):
    (HERE/'validation-state.json').write_text(json.dumps(dict(state=phase,pid=os.getpid(),**fields),indent=2)+'\n')
try:
    for label,command in (('std-final',['cargo','xtask','test','--since','534d5c7']),('clippy-final',['cargo','xtask','clippy','--package','ax-cpu','--package','someboot','--package','starry-kernel'])):
        state('running',step=label,command=command)
        with (HERE/(label+'.log')).open('w') as log:subprocess.run(command,cwd=ROOT,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
    state('complete')
except BaseException as error:
    state('failed',error=repr(error));raise
