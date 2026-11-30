from pathlib import Path
import datetime,json,os,subprocess
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent

def state(value,**fields):
 (HERE/'post-native-state.json').write_text(json.dumps(dict(state=value,pid=os.getpid(),updated=datetime.datetime.now().astimezone().isoformat(),calibration='calibration-v3',previous_failed_state='post-native-first-state.json',**fields),indent=2)+'\n')
try:
 assert json.loads((HERE/'timing/status.json').read_text())['state']=='complete'
 for system in ('venuos','linux'):
  command=['python3',str(HERE/'count-syscalls.py'),'--system',system,'--output',str(HERE/('count-'+system))]
  state('running',step='count-'+system,command=command)
  with (HERE/('count-'+system+'.log')).open('w') as log:subprocess.run(command,cwd=ROOT,stdout=log,stderr=subprocess.STDOUT,check=True)
 state('complete')
except BaseException as error:
 state('failed',error=repr(error));raise
