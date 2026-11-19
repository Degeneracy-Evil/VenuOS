from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime
import json
from pathlib import Path
import subprocess
import time

output=Path(__file__).resolve().parent
root=output.parents[2]
configs={'la64': (1, 51658), 'rv64': (0, 139764)}
commit=subprocess.check_output(['git','rev-parse','ca118bf'],cwd=root,text=True).strip()


def write(path,value):
    temp=path.with_suffix('.tmp'); temp.write_text(json.dumps(value,indent=2)+'\n'); temp.replace(path)


def run(arch):
    node,inode=configs[arch]
    prepared=output/f'prepared-{arch}'
    state_file=output/f'{arch}-supervisor-status.json'
    now=lambda: datetime.now().astimezone().isoformat(timespec='seconds')
    def state(label,**values):
        write(state_file,dict(state=label,updated=now(),**values))
    try:
        state('waiting-for-build')
        deadline=time.monotonic()+1200
        while time.monotonic() < deadline:
            status=prepared/'status.json'
            result=json.loads(status.read_text()) if status.exists() else {}
            if result.get('state')=='prepared': break
            if result.get('state')=='failed': raise RuntimeError(result)
            time.sleep(3)
        else: raise RuntimeError(f'build timed out for {arch}')
        manifest=json.loads((prepared/'manifest.json').read_text())
        assert manifest['commit']==commit and manifest['requested_node']==node and manifest['affinity_mode']=='qmp-vcpu'
        for phase,options in [('smoke',['--smoke','--start','0','--seconds','12']),('rdif-pcie',['--trigger-crate','rdif-pcie','--seconds','30'])]:
            name=f'{arch}-{phase}'
            cmd=['python3','venuos/scripts/buildstorm-fault-metrics.py','--arch',arch,'--prepared',str(prepared),
                 '--device','64512','--inode',str(inode),'--output',str(output/name),*options]
            with (output/f'{name}.stdout').open('xb') as log:
                process=subprocess.Popen(cmd,cwd=root,stdin=subprocess.DEVNULL,stdout=log,stderr=subprocess.STDOUT)
                write(output/f'{name}-launch.json',dict(pid=process.pid,started=now(),command=cmd,commit=commit,node=node))
                state(phase,pid=process.pid)
                if process.wait()!=0: raise RuntimeError(f'{name} failed; see {name}/status.json')
            result=json.loads((output/name/'fault-metrics.json').read_text())
            assert result['stages']['pi_selection_split']['count']>0
        state('complete')
    except BaseException as error:
        state('failed',error=str(error))
        raise


with ThreadPoolExecutor(max_workers=len(configs)) as executor:
    futures=[executor.submit(run,arch) for arch in configs]
    errors=[]
    for future in as_completed(futures):
        try: future.result()
        except Exception as error: errors.append(str(error))
    if errors: raise RuntimeError('; '.join(errors))
