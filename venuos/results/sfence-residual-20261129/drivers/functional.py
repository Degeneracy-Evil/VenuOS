from pathlib import Path
import json,os,subprocess
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
PREVIOUS=ROOT/'venuos/logs/svvptc-support-20261129'
env=os.environ.copy();env.update(DWARF='1',BACKTRACE='1',AXBUILD_NO_SNAPSHOT='1')
env['PATH']=str(HERE/'qemu-bin')+':'+env['PATH']
rows=[]
for label,marker in [('mm','SVVPTC_MM_PASS'),('file','SVVPTC_FILE_PASS')]:
 text=(HERE/f'functional-{label}-off.log').read_text(errors='replace')
 assert marker in text and 'STARRY_SYSTEM_TEST_SUMMARY: total=1 passed=1 failed=0' in text and 'RISC-V Svvptc new-PTE visibility: enabled' in text
 rows.append(dict(mode='off',test=label,passed=True,note='Project command succeeded in first run; independently checked the actual case success marker. File case does not print the MM program-specific ALL TESTS PASSED string.'))
try:
 for mode in ('on',):
  env['SFENCE_MODEL']=mode
  for label,config,rootfs,marker in [('mm','competition-mm.toml','mm-rootfs.img','SVVPTC_MM_PASS'),('file','competition-private-cache.toml','private-cache-rootfs.img','SVVPTC_FILE_PASS')]:
   state=dict(state='running',mode=mode,test=label,pid=os.getpid())
   (HERE/'functional-state.json').write_text(json.dumps(state,indent=2)+'\n')
   command=['cargo','xtask','starry','test','qemu','--build-config','venuos/configs/build-riscv64-qemu-mprotect-fresh-pte.toml','--qemu-config',str(PREVIOUS/config),'--rootfs',str(PREVIOUS/rootfs),'--fixed-elf',str(PREVIOUS/'candidate/assets/rv64/starryos')]
   path=HERE/f'functional-{label}-{mode}.log'
   with path.open('w') as log:subprocess.run(command,cwd=ROOT,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
   text=path.read_text(errors='replace');assert 'STARRY_SYSTEM_TEST_SUMMARY: total=1 passed=1 failed=0' in text and marker in text and 'RISC-V Svvptc new-PTE visibility: enabled' in text
   rows.append(dict(mode=mode,test=label,passed=True,command=command))
 (HERE/'functional-state.json').write_text(json.dumps(dict(state='complete',rows=rows),indent=2)+'\n')
except BaseException as error:
 (HERE/'functional-state.json').write_text(json.dumps(dict(state='failed',error=repr(error),rows=rows),indent=2)+'\n');raise
