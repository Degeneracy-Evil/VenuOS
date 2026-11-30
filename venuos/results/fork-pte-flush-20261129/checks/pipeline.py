from pathlib import Path
import ast,datetime,json,os,subprocess,sys
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
PREVIOUS=ROOT/'venuos/logs/svvptc-support-20261129'
CONFIG='venuos/configs/build-riscv64-qemu-fork-defer-flush.toml'
env=os.environ.copy();env.update(DWARF='1',BACKTRACE='1',AXBUILD_NO_SNAPSHOT='1',CARGO_BUILD_JOBS='24',VENUOS_QEMU_SVVPTC='on')
env['PATH']=str(HERE/'qemu-bin')+':'+env['PATH']
rows=[]
def save(state,**extra):
 (HERE/'pipeline-state.json').write_text(json.dumps(dict(state=state,rows=rows,pid=os.getpid(),updated=datetime.datetime.now().astimezone().isoformat(),**extra),indent=2)+'\n')
def run(label,command,expect=()):
 save('running',step=label,command=command)
 with (HERE/(label+'.log')).open('w') as log:subprocess.run(command,cwd=ROOT,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
 text=(HERE/(label+'.log')).read_text(errors='replace')
 for marker in expect:assert marker in text,(label,marker)
 rows.append(dict(label=label,command=command,passed=True));save('running',step=label)
try:
 for p in HERE.glob('*.py'):ast.parse(p.read_text(),filename=str(p))
 run('freeze',['python3',str(HERE/'freeze.py')])
 run('clippy',['cargo','xtask','clippy','--package','starry-kernel'],['all clippy checks passed'])
 run('ktest',['cargo','xtask','ktest','qemu','-p','starry-kernel','--arch','riscv64','--profile','release','--config',CONFIG,'--qemu-config',str(HERE/'ktest-qemu.toml')],['AXTEST_SUITE_OK','cow_try_clone_publishes_parent_and_child','fork_parent_unpublished_commit_restores_write'])
 for mode in ['off','on']:
  env['VENUOS_QEMU_SVVPTC']=mode
  for label,config,rootfs,marker in [('mm','competition-mm.toml','mm-rootfs.img','SVVPTC_MM_PASS'),('file','competition-private-cache.toml','private-cache-rootfs.img','SVVPTC_FILE_PASS')]:
   expected='RISC-V Svvptc new-PTE visibility: '+('enabled' if mode=='on' else 'disabled')
   run('functional-'+label+'-'+mode,['cargo','xtask','starry','test','qemu','--build-config',CONFIG,'--qemu-config',str(PREVIOUS/config),'--rootfs',str(PREVIOUS/rootfs),'--fixed-elf',str(HERE/'candidate/assets/rv64/starryos')],[marker,'STARRY_SYSTEM_TEST_SUMMARY: total=1 passed=1 failed=0',expected])
 env['VENUOS_QEMU_SVVPTC']='on'
 run('timing',['python3',str(HERE/'measure.py')])
 run('counts',['python3',str(HERE/'count-syscalls.py'),'--system','venuos','--output',str(HERE/'counts')])
 save('complete')
except BaseException as error:
 save('failed',error=repr(error));raise
