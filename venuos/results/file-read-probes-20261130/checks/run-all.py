from pathlib import Path
import importlib.util,json,subprocess,sys
ROOT=Path('/home/wzy/Venuos');OUT=Path(__file__).resolve().parent
spec=importlib.util.spec_from_file_location('file_runner',ROOT/'venuos/experiments/file-read-probes/run.py');r=importlib.util.module_from_spec(spec);spec.loader.exec_module(r)
path=OUT/'driver.json';assert not path.exists();state=dict(state='running',completed=[]);r.write(path,state)
try:
 for variant in ['private_rw','private_ro']:
  state['current']='profile-'+variant;r.write(path,state)
  d=r.run_one(OUT,'rv64','venuos',1,variant);state['completed'].append(str(d));r.write(path,state)
 state['current']='native-matrix';r.write(path,state)
 subprocess.run(['python3',str(ROOT/'venuos/experiments/file-read-probes/run.py'),'--output',str(OUT),'matrix'],cwd=ROOT,check=True)
 state['state']='complete';r.write(path,state)
except BaseException as error:
 state.update(state='failed',error=repr(error));r.write(path,state);raise
