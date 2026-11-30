"""Run Linux Svvptc off/on on the same frozen kernel, disk and CPU placement."""
import json
import os
from pathlib import Path
import signal
import subprocess
import time
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
PRIOR=ROOT/'venuos/logs/host-cost-20261129'
owner=4051777
assert not Path(f'/proc/{owner}').exists(), 'prior cohort still live'
def state(phase,**extra):
    (HERE/'state-v2.json').write_text(json.dumps(dict(state=phase,pid=os.getpid(),prior_pid=owner,**extra),indent=2)+'\n')
state('ready')
try:
    prior=json.loads((PRIOR/'ifunc-linux-generic-screen/status.json').read_text())
    assert prior['state']=='complete',prior
    for feature in ('off','on'):
        state('running',feature=feature)
        with (HERE/f'{feature}-v2.log').open('w') as log:
            subprocess.run(['python3',str(PRIOR/'run-ifunc.py'),'--system','linux','--mode','generic','--cpu-svvptc',feature,'--output',str(HERE/(feature+'-v2'))],stdout=log,stderr=subprocess.STDOUT,check=True)
    state('complete')
    hold=ROOT/'venuos/logs/mmu-instructions-20261129/dependency-hold.json'
    record=json.loads(hold.read_text());os.kill(record['pid'],signal.SIGCONT)
    record.update(released=True);hold.write_text(json.dumps(record,indent=2)+'\n')
except BaseException as error:
    state('failed',error=repr(error));raise
