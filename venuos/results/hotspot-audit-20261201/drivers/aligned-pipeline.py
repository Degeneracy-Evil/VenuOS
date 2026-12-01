from pathlib import Path
import copy,datetime,importlib.util,json,os,subprocess,sys,time
ROOT=Path('/home/wzy/Venuos');D=ROOT/'venuos/logs/hotspot-audit-20261201';RUN=ROOT/'venuos/experiments/hotspot-audit/run.py';FREEZE=ROOT/'venuos/experiments/fault-publication/run.py';CONFIG=D/'build-loongarch64-aligned-metrics.toml';rows=[]
def read(p):return json.loads(p.read_text())
def write(p,d):p.write_text(json.dumps(d,indent=2)+'\n')
def save(state,**extra):write(D/'aligned-pipeline-state.json',dict(state=state,steps=rows,pid=os.getpid(),updated=datetime.datetime.now().astimezone().isoformat(),**extra))
save('waiting',dependency='resume-pipeline complete and production Rust restored')
while True:
 status=read(D/'resume-pipeline-state.json')
 if status['state']=='failed':raise RuntimeError(('prior phase failed',status))
 if status['state']=='complete' and 'PRODUCTION_RUST_RESTORED' in (D/'resume-pipeline.log').read_text() and not subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT):break
 time.sleep(1)
assert read(D/'summary.json')['passed']
subprocess.run(['git','apply',str(D/'diagnostic.patch')],cwd=ROOT,check=True)
source=(D/'diagnostic.patch').read_bytes();assert subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)==source
paths=read(D/'plan.json')['source_backups'];modified={p:(ROOT/p).read_bytes() for p in paths}
def run(label,cmd):
 assert subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)==source
 cmd=list(map(str,cmd));save('running',step=label,command=cmd)
 with (D/(label+'.log')).open('w') as f:r=subprocess.run(cmd,cwd=ROOT,stdout=f,stderr=subprocess.STDOUT)
 rows.append(dict(label=label,command=cmd,returncode=r.returncode));save('running',step=label)
 if r.returncode:raise RuntimeError((label,r.returncode))
try:
 run('build-aligned-la64',['cargo','xtask','starry','build','--arch','loongarch64','-c',CONFIG])
 run('freeze-aligned-la64',[sys.executable,FREEZE,'--output',D/'aligned-kernels/la64','freeze','--arch','la64','--config',CONFIG])
 spec=importlib.util.spec_from_file_location('aligned_diagnostics',RUN);module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module)
 out=D/'aligned-runs';out.mkdir();prepared=copy.deepcopy(read(D/'runs/prepared.json'))
 for arch,info in prepared['images'].items():
  image=Path(info['path']);assert image.stat().st_mtime_ns==info['mtime_ns'] and module.sha(image)==info['sha256']
  target=out/('rootfs-'+arch+'.img');target.hardlink_to(image);info.update(parent=copy.deepcopy(info),path=str(target))
 directory=D/'aligned-kernels/la64';prepared['inputs']['la64']['venuos']=dict(directory=str(directory),manifest=read(directory/'manifest.json'))
 prepared['alignment_control']=read(D/'alignment-plan.json');write(out/'prepared.json',prepared)
 (out/'qemu-bin').mkdir()
 for full in ['riscv64','loongarch64']:(out/'qemu-bin'/('qemu-system-'+full)).symlink_to(ROOT/'venuos/experiments/fault-publication/qemu-wrapper.py')
 module.CONFIGS['la64']=CONFIG;state=dict(state='running',completed=[]);write(out/'matrix.json',state)
 for case in ['protect_64k','protect_2m','protect_16m']:
  assert subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)==source
  save('running',step=case)
  directory=module.run(out,'la64',case);state['completed'].append(str(directory));write(out/'matrix.json',state)
 state['state']='complete';write(out/'matrix.json',state);save('complete')
except BaseException as error:save('failed',error=repr(error));raise
finally:
 for path in paths:
  assert (ROOT/path).read_bytes()==modified[path],path
  (ROOT/path).write_bytes((D/'original'/path).read_bytes())
 assert not subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)
 print('PRODUCTION_RUST_RESTORED',flush=True)
