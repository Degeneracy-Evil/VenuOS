from pathlib import Path
import json, subprocess, sys
root=Path('/home/wzy/Venuos');out=Path(sys.argv[1])
steps=[('prepare', ['python3','venuos/scripts/buildstorm-profile.py','prepare','--arch','la64','--node','1','--output',str(out/'official-prepared-la64')]),
       ('latency', ['python3','venuos/scripts/buildstorm-profile.py','run','--arch','la64','--node','1','--mode','latency','--prepared',str(out/'official-prepared-la64'),'--output',str(out/'official-latency-la64')])]
for stage,command in steps:
    (out/'runtime-validation-status.json').write_text(json.dumps({'state':'running','stage':stage})+'\n')
    with (out/f'official-{stage}-la64.log').open('w') as log:
        result=subprocess.run(command,cwd=root,stdout=log,stderr=subprocess.STDOUT)
    if result.returncode:
        (out/'runtime-validation-status.json').write_text(json.dumps({'state':'failed','stage':stage,'exit_code':result.returncode})+'\n');sys.exit(result.returncode)
(out/'runtime-validation-status.json').write_text(json.dumps({'state':'complete','purpose':'runtime validation; not matched observer-cost measurement'})+'\n')
