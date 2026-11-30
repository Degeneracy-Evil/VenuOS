"""Run Linux Svvptc off/on on the same frozen kernel, disk and CPU placement."""
import json
import os
from pathlib import Path
import signal
import subprocess
import time
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
PRIOR=ROOT/'venuos/logs/host-cost-20261129'
owner=4051777;stat=Path(f'/proc/{owner}/stat')
identity=stat.read_text().split(') ',1)[1].split()[19]
def state(phase,**extra):
    (HERE/'state.json').write_text(json.dumps(dict(state=phase,pid=os.getpid(),prior_pid=owner,prior_start_ticks=identity,**extra),indent=2)+'\n')
state('waiting')
while True:
    try:
        if stat.read_text().split(') ',1)[1].split()[19]!=identity:break
    except FileNotFoundError:break
    time.sleep(2)
try:
    prior=json.loads((PRIOR/'ifunc-linux-generic-screen/status.json').read_text())
    assert prior['state']=='complete',prior
    for feature in ('off','on'):
        state('running',feature=feature)
        with (HERE/f'{feature}.log').open('w') as log:
            subprocess.run(['python3',str(PRIOR/'run-ifunc.py'),'--system','linux','--mode','generic','--cpu-svvptc',feature,'--output',str(HERE/feature)],stdout=log,stderr=subprocess.STDOUT,check=True)
    state('complete')
    hold=ROOT/'venuos/logs/mmu-instructions-20261129/dependency-hold.json'
    record=json.loads(hold.read_text());os.kill(record['pid'],signal.SIGCONT)
    record.update(released=True);hold.write_text(json.dumps(record,indent=2)+'\n')
except BaseException as error:
    state('failed',error=repr(error));raise
