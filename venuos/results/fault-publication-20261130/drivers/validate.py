from pathlib import Path
import datetime,json,os,subprocess
ROOT=Path('/home/wzy/Venuos');D=ROOT/'venuos/logs/fault-publication-20261130';LA=ROOT/'venuos/logs/la64-mprotect-20261130'
assert json.loads((D/'functional/functional.json').read_text())['state']=='complete'
assert json.loads((LA/'matrix.json').read_text())['state']=='complete'
patch=subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)
assert patch==(D/'pin-candidate-formatted.patch').read_bytes()
rows=[]
def save(state,**extra):
 (D/'validation-state.json').write_text(json.dumps(dict(state=state,steps=rows,pid=os.getpid(),updated=datetime.datetime.now().astimezone().isoformat(),**extra),indent=2)+'\n')
def run(label,command,markers,env=None):
 assert subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)==patch
 command=list(map(str,command));save('running',step=label,command=command)
 with (D/(label+'.log')).open('w') as f:result=subprocess.run(command,cwd=ROOT,env=env,stdout=f,stderr=subprocess.STDOUT)
 rows.append(dict(label=label,command=command,returncode=result.returncode));save('running',step=label)
 if result.returncode:raise RuntimeError((label,result.returncode))
 text=(D/(label+'.log')).read_text(errors='replace')
 for marker in markers:assert marker in text,(label,marker)
try:
 for arch,config,checks in [('riscv64','venuos/configs/build-riscv64-qemu-fork-defer-flush.toml',D/'checks'),('loongarch64','venuos/configs/build-loongarch64-qemu-mprotect-unchanged.toml',LA/'checks')]:
  env=os.environ.copy();env['PATH']=str(checks/'qemu-bin')+os.pathsep+env['PATH'];env['MM_KTEST_QEMU_AUDIT']=str(checks/'qemu-actual.json')
  run('ktest-'+arch,['cargo','xtask','ktest','qemu','-p','starry-kernel','--arch',arch,'--profile','release','--config',config,'--qemu-config',checks/('ktest-'+arch+'.toml')],['AXTEST_SUITE_OK','independent_file_backends_share_page_object','evicting_file_page_rejects_publication_as_retry','optional_read_batch_cancellation_preserves_other_publishers','mprotect_unpublished_commit_restores_pte_and_vma','partial_huge_mprotect_splits_slots_without_copying_the_page'],env)
 run('clippy',['cargo','xtask','clippy','--package','starry-kernel'],['all clippy checks passed'])
 save('complete')
except BaseException as error:save('failed',error=repr(error));raise
