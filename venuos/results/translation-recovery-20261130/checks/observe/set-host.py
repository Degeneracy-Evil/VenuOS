import gdb,json
from pathlib import Path
c=json.loads(Path(gdb.convenience_variable('config_path').string()).read_text());out=Path(c['directory']);result=dict(requested=c['stlb_ps'],scope='Only CPU0 CSR_STLBPS is assigned before any timed case; all vCPUs stopped by guest gdbstub.')
try:
 gdb.execute('set pagination off');gdb.execute('set confirm off');gdb.execute('file '+c['qemu']);gdb.execute('attach '+str(c['qemu_pid']))
 cs=gdb.parse_and_eval('cpus_queue.tqh_first')
 while int(cs['cpu_index'])!=0:cs=cs['node']['tqe_next']
 arch=cs.cast(gdb.lookup_type('LoongArchCPU').pointer());env=arch['env'];result['before']=int(env['CSR_STLBPS']);result['pc']=int(env['pc']);assert result['before']==12 and result['pc']==0x120000b6c
 valid=sum(bool(int(env['tlb'][i]['tlb_misc'])&1) for i in range(2048));result['valid_stlb_entries_before']=valid;assert valid==0
 expression='((LoongArchCPU*)0x%x)->env.CSR_STLBPS'%int(arch)
 gdb.execute('set '+expression+' = '+str(c['stlb_ps']))
 result['after']=int(gdb.parse_and_eval(expression));assert result['after']==c['stlb_ps'];result['passed']=True
except BaseException as error:result['error']=repr(error)
finally:
 (out/'stlb-treatment.json').write_text(json.dumps(result,indent=2)+'\n')
 try:gdb.execute('detach')
 except gdb.error:pass
