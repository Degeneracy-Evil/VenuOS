from pathlib import Path
import gzip,struct,subprocess,json
from collections import Counter
root=Path('venuos/logs/windowed-20261118')
elf=root/'prepared-la64/assets/la64/starryos'
tool='/home/wzy/opt/loongarch64-linux-musl-cross/bin/loongarch64-linux-musl-addr2line'
events=[]
for start in (700,1250):
 for e in struct.iter_unpack('<20Q',gzip.decompress((root/f'segments-la64/window-{start}/analysis/events.gz').read_bytes())):
  if e[0]==4 and not e[5]:events.append(e)
pcs=sorted({p for e in events for p in e[12:] if p})
out=subprocess.check_output([tool,'-C','-f','-e',str(elf)],input=''.join(f'{p:x}\n' for p in pcs),text=True).splitlines()
names={p:out[i*2] for i,p in enumerate(pcs)}
c=Counter()
for e in events:
 stack=[p for p in e[12:] if p]
 if any('handle_page_fault_with_available_memory' in names[p] for p in stack) and any('pi_park_current_once' in names[p] for p in stack):
  for p in stack:c[p]+=1
result=[]
for p,count in c.most_common(12):
 text=subprocess.check_output([tool,'-C','-f','-i','-e',str(elf),hex(p)],text=True)
 result.append(dict(pc=hex(p),count=count,inline=text))
Path('venuos/logs/fault-analysis-20261119/inline.json').write_text(json.dumps(result,indent=2)+'\n')
for r in result[:5]:print(r)
