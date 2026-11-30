from pathlib import Path
import datetime,importlib.util,json
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
spec=importlib.util.spec_from_file_location('micro_run',ROOT/'venuos/experiments/cpu-mm-probes/run.py');run=importlib.util.module_from_spec(spec);spec.loader.exec_module(run)
path=HERE/'nohuge-rv64.json';assert not path.exists()
state=dict(state='running',started=datetime.datetime.now().astimezone().isoformat(),scale=4,policy='nohuge',scope='RV64 controlled follow-up after the default matrix found repeatable warm dense read slowdown. Same frozen binaries and work counts; process PR_SET_THP_DISABLE before mappings. Not an architecture-wide second matrix.',completed=[])
run.write(path,state)
try:
 for sample in range(1,4):
  for system in (['linux','venuos'] if sample%2 else ['venuos','linux']):
   state['current']=dict(sample=sample,system=system);run.write(path,state)
   directory=run.run_one(HERE,'rv64',system,sample,4,'nohuge','all',None)
   state['completed'].append(str(directory));run.write(path,state)
 state.update(state='complete',finished=datetime.datetime.now().astimezone().isoformat());run.write(path,state)
except BaseException as error:
 state.update(state='failed',error=repr(error));run.write(path,state);raise
