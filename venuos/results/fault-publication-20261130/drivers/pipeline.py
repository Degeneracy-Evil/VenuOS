from pathlib import Path
import datetime, hashlib, json, os, subprocess, sys
ROOT=Path('/home/wzy/Venuos')
D=ROOT/'venuos/logs/fault-publication-20261130'
RUN=ROOT/'venuos/experiments/fault-publication/run.py'
CONFIGS={'rv64':ROOT/'venuos/configs/build-riscv64-qemu-fork-defer-flush.toml','la64':ROOT/'venuos/configs/build-loongarch64-qemu-heap-prefault.toml'}
FULL={'rv64':'riscv64','la64':'loongarch64'}
rows=[]
def save(state,**extra):
 (D/'pipeline-state.json').write_text(json.dumps(dict(state=state,steps=rows,pid=os.getpid(),updated=datetime.datetime.now().astimezone().isoformat(),**extra),indent=2)+'\n')
def run(label,command):
 command=list(map(str,command));save('running',step=label,command=command)
 print(datetime.datetime.now().astimezone().isoformat(),label,flush=True)
 with (D/(label+'.log')).open('w') as f:
  result=subprocess.run(command,cwd=ROOT,stdout=f,stderr=subprocess.STDOUT)
 rows.append(dict(label=label,command=command,returncode=result.returncode));save('running',step=label)
 if result.returncode:raise RuntimeError((label,result.returncode))
def freeze(variant,arch):
 run('freeze-'+variant+'-'+arch,[sys.executable,RUN,'--output',D/(variant+'-kernels')/arch,'freeze','--arch',arch,'--config',CONFIGS[arch]])
try:
 # The RV64 control build was completed and checked by the caller before this script.
 assert not subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)
 freeze('control','rv64')
 run('build-control-la64',['cargo','xtask','starry','build','--arch',FULL['la64'],'-c',CONFIGS['la64']])
 freeze('control','la64')
 run('prepare-control',[sys.executable,RUN,'--output',D/'control','prepare','--kernels',D/'control-kernels','--images-from',D/'detail'])
 run('matrix-control',[sys.executable,RUN.with_name('matrix.py'),'--output',D/'control','--include-linux'])
 path=ROOT/'os/StarryOS/kernel/src/mm/aspace/backend/file.rs'
 assert path.read_bytes()==(D/'file-original.rs').read_bytes()
 path.write_bytes((D/'file-candidate.rs').read_bytes())
 run('fmt',['cargo','fmt'])
 run('rustfmt-file',['rustfmt','--edition','2024',path])
 changed=subprocess.check_output(['git','diff','--name-only','HEAD','--','*.rs'],cwd=ROOT,text=True).splitlines()
 assert changed==['os/StarryOS/kernel/src/mm/aspace/backend/file.rs'],changed
 (D/'pin-candidate-formatted.patch').write_bytes(subprocess.check_output(['git','diff','HEAD','--',path],cwd=ROOT))
 for arch in ['rv64','la64']:
  run('build-candidate-'+arch,['cargo','xtask','starry','build','--arch',FULL[arch],'-c',CONFIGS[arch]])
  freeze('candidate',arch)
 run('prepare-candidate',[sys.executable,RUN,'--output',D/'candidate','prepare','--kernels',D/'candidate-kernels','--images-from',D/'detail'])
 run('matrix-candidate',[sys.executable,RUN.with_name('matrix.py'),'--output',D/'candidate'])
 run('analyze',[sys.executable,RUN.with_name('analyze.py'),'--output',D])
 save('complete')
except BaseException as error:
 save('failed',error=repr(error));raise
