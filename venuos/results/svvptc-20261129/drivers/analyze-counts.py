from bisect import bisect_right
from collections import Counter,defaultdict
from pathlib import Path
import hashlib,json,struct,subprocess
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
LLVM=Path.home()/'.rustup/toolchains/nightly-2026-09-04-x86_64-unknown-linux-gnu/lib/rustlib/x86_64-unknown-linux-gnu/bin'
elf=HERE/'candidate/assets/rv64/starryos'
sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
manifest=json.loads((HERE/'candidate/manifest.json').read_text())
assert sha(elf)==manifest['assets']['rv64']['kernel_sha256']['starryos']
listing=subprocess.check_output([str(LLVM/'llvm-nm'),'-n','-S','-C','--defined-only',str(elf)],text=True)
(HERE/'kernel-symbols.txt').write_text(listing)
groups=defaultdict(list)
for line in listing.splitlines():
 fields=line.split(maxsplit=3)
 if len(fields)==4 and fields[2].lower()=='t':
  address,size=int(fields[0],16),int(fields[1],16)
  if size:groups[address].append(dict(name=fields[3],size=size))
starts=sorted(groups)
def lookup(pc):
 index=bisect_right(starts,pc)-1
 if index<0:return 'unmapped:'+hex(pc)
 names=sorted({row['name'] for row in groups[starts[index]] if pc<starts[index]+row['size']})
 return ' | '.join(names) if names else 'unmapped:'+hex(pc)
sources={'short_off':HERE/'mm-counts-off.json','short_on':HERE/'mm-counts-on.json','full_on':HERE/'count-full-on/mmu-counts.json'}
data={key:json.loads(path.read_text()) for key,path in sources.items()}
words={}
for rows in data.values():
 assert rows['started'] and rows['stopped']
 for row in rows['sites']:
  assert words.setdefault(row['pc'],row['word'])==row['word']
pcs=sorted(words,key=lambda pc:int(pc,16))
with elf.open('rb') as binary:
 header=binary.read(64)
 assert header[:6]==b'\x7fELF\x02\x01' and struct.unpack_from('<H',header,18)[0]==243
 phoff=struct.unpack_from('<Q',header,32)[0]
 phsize,phnum=struct.unpack_from('<HH',header,54)
 segments=[]
 for i in range(phnum):
  binary.seek(phoff+i*phsize)
  kind,flags,offset,address,physical,size,memory,alignment=struct.unpack('<IIQQQQQQ',binary.read(56))
  if kind==1 and flags&1:segments.append((address,size,offset))
 for pc,word in words.items():
  address=int(pc,16)
  matches=[offset+address-start for start,size,offset in segments if start<=address and address+4<=start+size]
  assert len(matches)==1,(pc,matches)
  binary.seek(matches[0]);assert int.from_bytes(binary.read(4),'little')==int(word,16),pc
trace_text=subprocess.check_output(['/usr/bin/addr2line','-a','-f','-C','-i','-e',str(elf),*pcs],text=True)
(HERE/'count-sites-addr2line.txt').write_text(trace_text)
traces={};current=None
for line in trace_text.splitlines():
 key=line.strip().rstrip(':')
 if key.startswith('0x') and all(c in '0123456789abcdefABCDEF' for c in key[2:]):
  current=hex(int(key,16));traces[current]=[]
 elif current is not None:traces[current].append(line)
result={}
for key,rows in data.items():
 totals=Counter();owners=Counter();enriched=[]
 for row in rows['sites']:
  assert sum(row['cpus'])==row['count']==sum(edge['count'] for edge in row['callers'])
  for cpu,count in enumerate(row['cpus']):assert count==sum(edge['count'] for edge in row['callers'] if edge['cpu']==cpu)
  owner=lookup(int(row['pc'],16));totals[row['kind']]+=row['count'];owners[row['kind'],owner]+=row['count']
  callers=Counter()
  for edge in row['callers']:
   ra=int(edge['ra'],16);callers[lookup(ra-1) if ra else 'zero-ra']+=edge['count']
  enriched.append(dict(**row,physical_function=owner,inline_trace=traces.get(row['pc'],[]),return_address_functions=[dict(function=name,count=count) for name,count in callers.most_common()]))
 result[key]=dict(totals=dict(totals),sfence_total=sum(count for kind,count in totals.items() if kind.startswith('sfence_')),owners=[dict(kind=kind,function=name,count=count) for (kind,name),count in owners.most_common()],sites=sorted(enriched,key=lambda row:row['count'],reverse=True),counts_sha256=sha(sources[key]))
short={key:{row['pc']:row for row in result[key]['sites']} for key in ('short_off','short_on')}
targets=[]
for pc in pcs:
 trace='\n'.join(traces.get(pc,[]))
 if 'update_mmu_cache_new_mapping' in trace or 'finish_read_batch' in trace:
  targets.append(dict(pc=pc,physical_function=lookup(int(pc,16)),inline_trace=traces.get(pc,[]),short_counts={key:short[key].get(pc,{}).get('count',0) for key in short},full_on_count=next((row['count'] for row in result['full_on']['sites'] if row['pc']==pc),0)))
output=dict(symbolizer=dict(path='/usr/bin/addr2line',sha256=sha(Path('/usr/bin/addr2line')),version=subprocess.check_output(['/usr/bin/addr2line','--version'],text=True).splitlines()[0]),elf_sha256=sha(elf),validated_instruction_sites=len(words),function_index_sha256=sha(HERE/'kernel-symbols.txt'),traces_sha256=sha(HERE/'count-sites-addr2line.txt'),profiles=result,new_mapping_trace_sites=targets,limits=['Kernel instruction PCs only; firmware below the kernel threshold is excluded.','RA gives a machine continuation, not a complete Rust call chain; inlining, tail calls and shared text can merge logical callers.','Instruction kind names classify encoded operands, not runtime register values or TLB misses.','A shared SFENCE site cannot distinguish fresh and existing mappings solely from its PC.','Instruction-profile elapsed times are excluded from native performance results.'])
(HERE/'count-site-analysis.json').write_text(json.dumps(output,indent=2)+'\n')
for key,profile in result.items():
 print(key,'SFENCE',profile['sfence_total'])
 for owner in [row for row in profile['owners'] if row['kind'].startswith('sfence_')][:12]:print(owner)
print('new mapping trace sites',json.dumps(targets,indent=2))
