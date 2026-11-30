import gdb,json,os,subprocess
from pathlib import Path
c=json.loads(Path(gdb.convenience_variable('config_path').string()).read_text());out=Path(c['directory']);helpers=Path(__file__).parent
def host(script,config,logname):
 path=out/(logname+'.json');path.write_text(json.dumps(config,indent=2)+'\n')
 command=[c['gdb'],'--nx','--quiet','--batch','--data-directory='+c['gdb_data'],'-ex','set $config_path = "'+str(path)+'"','-x',str(helpers/script)]
 with (out/(logname+'.log')).open('w') as log:subprocess.run(command,stdout=log,stderr=subprocess.STDOUT,env=os.environ.copy(),timeout=45,check=True)
gdb.execute('set pagination off');gdb.execute('set confirm off');gdb.execute('file '+c['probe']);gdb.execute('target remote 127.0.0.1:'+str(c['port']))
bp=gdb.Breakpoint('*0x120000b6c',type=gdb.BP_HARDWARE_BREAKPOINT)
try:
 gdb.execute('continue');assert int(gdb.parse_and_eval('$pc'))==0x120000b6c and int(gdb.parse_and_eval('$r4'))==0;bp.delete()
 host('set-host.py',c,'set-host-config');t=json.loads((out/'stlb-treatment.json').read_text());assert t.get('passed'),t
 # Confirm cache geometry after warming the large workset, still before its timer.
 bp=gdb.Breakpoint('*0x120000b6c',type=gdb.BP_HARDWARE_BREAKPOINT);bp.condition='$r4 == 256 && $r5 == 16384'
 gdb.execute('continue');bp.delete();gdb.execute('thbreak *0x120000cc0');gdb.execute('continue')
 regs={name:int(gdb.parse_and_eval('$'+name)) for name in ['pc','r22','r23','r24','r29']}
 assert regs['pc']==0x120000cc0 and regs['r22']==256 and regs['r23']==0 and regs['r29']==16384
 c.update(pc=regs['pc'],base=regs['r24'],points=256,stride=16384,registers=regs)
 host('host.py',c,'host-config');snapshot=json.loads((out/'host-snapshot.json').read_text());assert 'error' not in snapshot and snapshot['csr']['CSR_STLBPS']==c['stlb_ps'],snapshot.get('error')
 (out/'treatment-observer-passed.json').write_text(json.dumps(dict(passed=True,all_pauses_before_timers=True,stlb_ps=c['stlb_ps']),indent=2)+'\n')
except BaseException as error:
 (out/'observer-error.json').write_text(json.dumps(dict(error=repr(error)),indent=2)+'\n');raise
finally:
 try:gdb.execute('detach')
 except gdb.error:pass
