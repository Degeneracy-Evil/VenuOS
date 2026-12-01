from pathlib import Path
from collections import deque
import json,re,subprocess
D=Path('/home/wzy/Venuos/venuos/logs/fault-publication-20261130')
rows=[]
for arch in ['rv64','la64']:
 for variant in ['control','candidate']:
  path=D/(variant+'-kernels')/arch/'assets'/arch/'starryos'
  expected={'FilePageEntry','CachedPagePin'}|({'PublicationPins'} if variant=='candidate' else set())
  proc=subprocess.Popen(['readelf','--debug-dump=info',str(path)],stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,text=True)
  found={};pending=None;context=deque(maxlen=4)
  try:
   for line in proc.stdout:
    match=re.search(r'DW_AT_name\s*: (?:\([^)]*\): )?([A-Za-z]+)\s*$',line)
    if match and match[1] in expected and match[1] not in found:
     pending=match[1];found[pending]={'context_before':list(context),'context':[line]}
    elif pending:
     found[pending]['context'].append(line)
     size=re.search(r'DW_AT_byte_size\s*:\s*(\d+)',line)
     if size:found[pending]['bytes']=int(size[1]);pending=None
    context.append(line)
    if set(found)==expected and all('bytes' in d for d in found.values()):break
  finally:
   proc.stdout.close();proc.terminate();proc.wait()
  assert set(found)==expected and all('bytes' in d for d in found.values()),(arch,variant,found)
  rows.append(dict(arch=arch,variant=variant,elf=str(path),types=found))
  print(arch,variant,{k:d['bytes'] for k,d in found.items()},flush=True)
(D/'checks/type-layout.json').write_text(json.dumps(dict(scope='Offline readelf DWARF byte_size of frozen production ELF types; not a runtime allocator or resident-footprint measurement.',rows=rows),indent=2)+'\n')
