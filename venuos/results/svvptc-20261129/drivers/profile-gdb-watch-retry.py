import gdb,json,struct
from pathlib import Path
HERE=Path('/home/wzy/Venuos/venuos/logs/svvptc-support-20261129')
config=json.loads((HERE/'profile-gdb.json').read_text())
gdb.execute('set pagination off');gdb.execute('set confirm off');gdb.execute('set print elements 16');gdb.execute('set print max-depth 3')
gdb.execute('set logging file '+str(HERE/'profile-gdb-retry.log'));gdb.execute('set logging overwrite on');gdb.execute('set logging enabled on')
gdb.execute('file '+config['elf']);gdb.execute('target remote 127.0.0.1:'+str(config['port']))
address=int(config['symbol_address'],16)
with open(config['elf'],'rb') as binary:
 header=binary.read(64);phoff=struct.unpack_from('<Q',header,32)[0];phsize,phnum=struct.unpack_from('<HH',header,54)
 for i in range(phnum):
  binary.seek(phoff+i*phsize);kind,flags,offset,start,physical,size,memory,alignment=struct.unpack('<IIQQQQQQ',binary.read(56))
  if kind==1 and start<=address and address+32<=start+size:
   binary.seek(offset+address-start);expected=binary.read(32);break
 else:raise RuntimeError('fatal signal symbol not in an ELF load segment')
live=None
for candidate_thread in gdb.selected_inferior().threads():
 try:
  candidate_thread.switch()
  current=bytes(gdb.selected_inferior().read_memory(address,32))
  if current==expected:
   live=current;break
 except gdb.MemoryError:pass
assert live==expected, 'no hart exposes the expected kernel instruction mapping'
(HERE/'profile-gdb-mapping.json').write_text(json.dumps(dict(link_address=hex(address),runtime_address=hex(address),load_bias=0,elf_sha256=config['elf_sha256'],expected=expected.hex(),live=live.hex()),indent=2)+'\n')
class FatalObserver(gdb.Breakpoint):
 def stop(self):
  frame=gdb.newest_frame();pointers=[];errors=[]
  try:
   sig=frame.read_var('sig')
   if sig.address is not None:pointers.append(('sig',int(sig.address)))
  except Exception as error:errors.append(repr(error))
  for reg in ('a0','a1','a2'):
   try:pointers.append((reg,int(gdb.parse_and_eval('$'+reg))))
   except Exception as error:errors.append(repr(error))
  headers=[];hit=False
  for name,pointer in pointers:
   try:
    raw=bytes(gdb.selected_inferior().read_memory(pointer,32));signo,errno,code=struct.unpack_from('<iii',raw)
    headers.append(dict(source=name,address=hex(pointer),raw=raw.hex(),signo=signo,errno=errno,code=code,fault_address=hex(struct.unpack_from('<Q',raw,16)[0])))
    hit|=signo==7 and errno==0 and code in (1,2,3)
   except Exception as error:errors.append(repr(error))
  if not hit:return False
  result=dict(headers=headers,errors=errors,frames=[])
  for command,key in [('info registers','registers'),('bt 32','backtrace'),('thread apply all bt 8','all_backtraces')]:
   try:result[key]=gdb.execute(command,to_string=True)
   except Exception as error:result[key]=repr(error)
  current=frame
  for i in range(16):
   if current is None:break
   record=dict(number=i,function=current.name(),pc=hex(current.pc()),locals={})
   for name in ('sig','uctx','thread','address','flags','context','signal','aspace','error','result','plan','current'):
    try:record['locals'][name]=str(current.read_var(name))[:6000]
    except Exception:pass
   result['frames'].append(record);current=current.older()
  (HERE/'profile-sigbus-paused.json').write_text(json.dumps(result,indent=2)+'\n')
  print('SVVPTC_PROFILE_SIGBUS_CAPTURED; VM left paused for inspection')
  self.enabled=False
  return True
class ErrorOrigin(gdb.Breakpoint):
 def __init__(self,location,label):
  super().__init__(location,internal=True);self.label=label;self.hits=0
 def stop(self):
  self.hits+=1
  if self.hits>8:
   self.enabled=False;return False
  frame=gdb.newest_frame();record=dict(label=self.label,pc=hex(frame.pc()),thread=gdb.selected_thread().global_num,locals={})
  for name in ('file_len','file_end','file_read_offset','available','page_number','eof_page','file_backed','error','plan','request','preimage','range'):
   try:record['locals'][name]=str(frame.read_var(name))[:8000]
   except Exception:pass
  for command,key in [('info registers','registers'),('bt 16','backtrace')]:
   try:record[key]=gdb.execute(command,to_string=True)
   except Exception as error:record[key]=repr(error)
  with (HERE/'profile-error-origins.jsonl').open('a') as output:output.write(json.dumps(record)+'\n')
  return False
gdb.execute('set breakpoint pending on')
for source,label in [
 ('os/StarryOS/kernel/src/mm/aspace/backend/cow.rs:155','cow-file-eof-candidate'),
 ('os/StarryOS/kernel/src/mm/aspace/mod.rs:6660','mm-repair-candidate'),
 ('os/StarryOS/kernel/src/mm/aspace/mod.rs:6787','file-bad-address-candidate'),
 ('os/StarryOS/kernel/src/mm/aspace/mod.rs:6788','file-io-candidate'),
 ('os/StarryOS/kernel/src/mm/aspace/mod.rs:7013','file-empty-candidate')
]:
 if (HERE/'enable-origin-breakpoints').exists():
  try:ErrorOrigin(source,label)
  except Exception as error:print('SOURCE_OBSERVER_UNAVAILABLE',source,error)
FatalObserver('*'+hex(address))
print('SVVPTC_PROFILE_GDB_READY',flush=True)
try:gdb.execute('continue')
except gdb.error as error:print('SVVPTC_PROFILE_GDB_END',error,flush=True)

# Keep an actual fault stopped for bounded, read-only follow-up commands.
import time
sequence=0
while (HERE/'profile-sigbus-paused.json').exists() and gdb.selected_inferior().pid:
 request=HERE/'profile-gdb-input.json'
 if not request.exists():
  time.sleep(.2);continue
 sequence+=1
 payload=json.loads(request.read_text());request.rename(HERE/f'profile-gdb-input-{sequence}.json')
 with (HERE/'profile-gdb-output.log').open('a') as output:
  for command in payload['commands']:
   output.write('(gdb) '+command+'\n');output.flush()
   try:output.write(gdb.execute(command,to_string=True)+'\n')
   except Exception as error:output.write(repr(error)+'\n')
   output.flush()
