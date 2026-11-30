from pathlib import Path
import datetime,json,os,subprocess,time
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent

def state(value,**fields):
 (HERE/'post-native-state.json').write_text(json.dumps(dict(state=value,pid=os.getpid(),updated=datetime.datetime.now().astimezone().isoformat(),**fields),indent=2)+'\n')
try:
 state('waiting',step='native-timing')
 while True:
  status=json.loads((HERE/'timing/status.json').read_text())
  if status['state']=='failed':raise RuntimeError('native measurement failed; no overlapping follow-up')
  if status['state']=='complete':break
  time.sleep(.5)
 steps=[('calibration-v2',['python3','venuos/experiments/sfence-model/calibrate.py','--qemu',str(HERE/'qemu-build/qemu-system-riscv64'),'--official-qemu','/home/wzy/opt/qemu-10.0.2/bin/qemu-system-riscv64','--qemu-source',str(HERE/'qemu-src'),'--output',str(HERE/'calibration-v2')])]
 steps += [('count-'+system,['python3',str(HERE/'count-syscalls.py'),'--system',system,'--output',str(HERE/('count-'+system))]) for system in ('venuos','linux')]
 for label,command in steps:
  state('running',step=label,command=command)
  with (HERE/(label+'.log')).open('w') as log:subprocess.run(command,cwd=ROOT,stdout=log,stderr=subprocess.STDOUT,check=True)
 state('complete')
except BaseException as error:
 state('failed',error=repr(error));raise
