import json,pathlib,subprocess,sys
root=pathlib.Path('/home/wzy/Venuos');out=pathlib.Path(sys.argv[1]);jobs={}
for arch,node in [('rv64',0),('la64',1)]:
 (out/'status.json').write_text(json.dumps({'state':'preparing','arch':arch})+'\n')
 command=['python3','venuos/scripts/buildstorm-profile.py','prepare','--arch',arch,'--node',str(node),'--output',str(out/'prepared'/arch)]
 with (out/f'prepare-{arch}.log').open('w') as log:
  result=subprocess.run(command,cwd=root,stdout=log,stderr=subprocess.STDOUT)
 if result.returncode:
  (out/'status.json').write_text(json.dumps({'state':'failed','arch':arch,'stage':'prepare','returncode':result.returncode})+'\n');sys.exit(1)
(out/'status.json').write_text(json.dumps({'state':'prepared'})+'\n')
