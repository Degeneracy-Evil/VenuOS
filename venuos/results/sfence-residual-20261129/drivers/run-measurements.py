from pathlib import Path
import datetime,json,os,subprocess,time
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
try:
 while True:
  status=json.loads((HERE/'functional-state.json').read_text())
  if status['state']=='failed':raise RuntimeError('functional validation did not pass')
  if status['state']=='complete':break
  time.sleep(.2)
 command=['python3','venuos/scripts/sfence-model-experiment.py','--venuos-source',str(ROOT/'venuos/logs/svvptc-support-20261129/candidate'),'--linux-source',str(ROOT/'venuos/logs/linux-comparison-rv12-20261127/inputs/linux-rv64'),'--qemu',str(HERE/'qemu-build/qemu-system-riscv64'),'--firmware-directory','/home/wzy/opt/qemu-10.0.2/share/qemu','--reference','venuos/results/buildstorm-linux-20261127.json','--output',str(HERE/'timing')]
 (HERE/'measurement-state.json').write_text(json.dumps(dict(state='running',command=command,started=datetime.datetime.now().astimezone().isoformat(),pid=os.getpid()),indent=2)+'\n')
 with (HERE/'timing.log').open('w') as log:subprocess.run(command,cwd=ROOT,stdout=log,stderr=subprocess.STDOUT,check=True)
 (HERE/'measurement-state.json').write_text(json.dumps(dict(state='complete',finished=datetime.datetime.now().astimezone().isoformat()),indent=2)+'\n')
except BaseException as error:
 (HERE/'measurement-state.json').write_text(json.dumps(dict(state='failed',error=repr(error)),indent=2)+'\n');raise
