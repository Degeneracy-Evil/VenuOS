import gdb,json,os,re,subprocess
from pathlib import Path
config=json.loads(Path(gdb.convenience_variable('config_path').string()).read_text());out=Path(config['directory'])
gdb.execute('set pagination off');gdb.execute('set confirm off')
gdb.execute('file '+config['probe']);gdb.execute('target remote 127.0.0.1:'+str(config['port']))
bp=gdb.Breakpoint('*0x120000b6c',type=gdb.BP_HARDWARE_BREAKPOINT)
bp.condition='$r4 == 256 && $r5 == 16384'
try:
 gdb.execute('continue');assert int(gdb.parse_and_eval('$pc'))==0x120000b6c;bp.delete()
 gdb.execute('thbreak *0x120000cfc');gdb.execute('continue')
 regs={name:int(gdb.parse_and_eval('$'+name)) for name in ['pc','r22','r23','r24','r27','r29']}
 assert regs['pc']==0x120000cfc and regs['r22']==256 and regs['r23']==0 and regs['r27']==0 and regs['r29']==16384
 registers=gdb.execute('monitor info registers',to_string=True);(out/'guest-registers.log').write_text(registers)
 config.update(pc=regs['pc'],base=regs['r24'],points=256,stride=16384,registers=regs,live_code=bytes(gdb.selected_inferior().read_memory(regs['pc'],16)).hex())
 (out/'guest-snapshot.json').write_text(json.dumps(config,indent=2)+'\n')
 # Inspect the emulator itself while the guest gdbstub already holds all vCPUs stopped.
 host_config=out/'host-config.json';host_config.write_text(json.dumps(config,indent=2)+'\n')
 command=[config['gdb'],'--nx','--quiet','--batch','--data-directory='+config['gdb_data'],'-ex','set $config_path = "'+str(host_config)+'"','-x',str(Path(__file__).with_name('host.py'))]
 with (out/'host-gdb.log').open('w') as log:subprocess.run(command,stdout=log,stderr=subprocess.STDOUT,env=os.environ.copy(),check=True,timeout=45)
 snapshot=json.loads((out/'host-snapshot.json').read_text());assert 'error' not in snapshot,snapshot.get('error')
 # Keep the CSR dump and exact code identity even if a page-table query is unavailable.
 csr=snapshot['csr'];pwcl=csr['CSR_PWCL'];pwch=csr['CSR_PWCH'];base=csr['CSR_PGDL']&((1<<48)-1);va=config['base'];walk=[]
 levels=[(4,(pwch>>12)&63,(pwch>>18)&63),(3,pwch&63,(pwch>>6)&63),(2,(pwcl>>20)&31,(pwcl>>25)&31),(1,(pwcl>>10)&31,(pwcl>>15)&31),(0,pwcl&31,(pwcl>>5)&31)]
 for level,shift,width in levels:
  if not width:continue
  address=(base&((1<<48)-1))+((va>>shift)&((1<<width)-1))*8
  text=gdb.execute('monitor xp /1gx 0x%x'%address,to_string=True);walk.append(dict(level=level,shift=shift,width=width,physical=address,raw=text))
  found=re.search(r':\s*(?:0x)?([0-9a-fA-F]{8,16})',text)
  if not found:break
  value=int(found.group(1),16);walk[-1]['value']=value
  if level==0 or value&64:break
  base=value
 (out/'page-walk.json').write_text(json.dumps(walk,indent=2)+'\n')
except BaseException as error:
 (out/'observer-error.json').write_text(json.dumps(dict(error=repr(error)),indent=2)+'\n');raise
finally:
 try:gdb.execute('detach')
 except gdb.error:pass
