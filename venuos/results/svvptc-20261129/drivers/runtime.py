from pathlib import Path
import json,os,subprocess
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
assert json.loads((HERE/'validation-state.json').read_text())['state']=='complete'
env=os.environ.copy();env['PATH']=str(HERE/'qemu-bin')+':'+env['PATH'];env['VENUOS_QEMU_SVVPTC']='on';env['AXBUILD_NO_SNAPSHOT']='1';env['VENUOS_CAPTURE_ROOTFS']=str(HERE/'mm-rootfs.img')
def state(phase,**fields):
    (HERE/'runtime-state.json').write_text(json.dumps(dict(state=phase,pid=os.getpid(),**fields),indent=2)+'\n')
try:
    for label,command in (('cpu-paging-final-on',['cargo','xtask','arceos','test','qemu','--arch','riscv64','--test-group','cpu','--test-case','paging']),('mm-transition-default-final-on',['cargo','xtask','starry','test','qemu','--arch','riscv64','-c','qemu/system/mm-transition-safety'])):
        state('running',step=label,command=command)
        with (HERE/(label+'.log')).open('w') as log:subprocess.run(command,cwd=ROOT,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
    state('complete')
except BaseException as error:
    state('failed',error=repr(error));raise
