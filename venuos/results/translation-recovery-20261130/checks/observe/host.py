import gdb,json
from pathlib import Path
config=json.loads(Path(gdb.convenience_variable('config_path').string()).read_text())
out=Path(config['directory']);result=dict(read_only=True,guest=config)
try:
 gdb.execute('set pagination off');gdb.execute('set confirm off')
 gdb.execute('file '+config['qemu']);gdb.execute('attach '+str(config['qemu_pid']))
 cs=gdb.parse_and_eval('cpus_queue.tqh_first')
 while int(cs['cpu_index'])!=0:cs=cs['node']['tqe_next']
 arch=cs.cast(gdb.lookup_type('LoongArchCPU').pointer());env=arch['env']
 result['csr']={name:int(env[name]) for name in ['CSR_CRMD','CSR_ASID','CSR_PGDL','CSR_PWCL','CSR_PWCH','CSR_STLBPS','pc']}
 assert result['csr']['pc']==config['pc'] and result['csr']['CSR_CRMD']&3==3
 targets=[config['base']+i*config['stride'] for i in range(config['points'])]
 result['software_tlb']=[];fast=cs['neg']['tlb']['f'];desc=cs['neg']['tlb']['d']
 for mode in range(fast.type.range()[1]+1):
  f=fast[mode];d=desc[mode];size=int(f['mask'])//int(gdb.lookup_type('CPUTLBEntry').sizeof)+1
  if size>1<<24:raise RuntimeError('invalid TLB size')
  matches=0;unique=set();entries=[]
  for va in targets:
   index=(va>>12)&(size-1);unique.add(index);entry=f['table'][index]
   tag=int(entry['addr_read'])&((1<<64)-1)
   matches+=((tag&~4095)==(va&~4095))
  for index in sorted(unique):
   entry=f['table'][index];entries.append(dict(index=index,addr_read=int(entry['addr_read'])&((1<<64)-1),addr_code=int(entry['addr_code'])&((1<<64)-1)))
  result['software_tlb'].append(dict(mode=mode,size=size,used=int(d['n_used_entries']),window_max=int(d['window_max_entries']),target_unique_indices=len(unique),target_hits=matches,entries=entries))
 current_asid=result['csr']['CSR_ASID']&1023;stlb_ps=result['csr']['CSR_STLBPS']&63
 result['architectural_tlb']=[];covered=set();ps_hist={}
 for i in range(2112):
  entry=env['tlb'][i];misc=int(entry['tlb_misc']);e0=int(entry['tlb_entry0']);e1=int(entry['tlb_entry1'])
  if not misc&1:continue
  ps=stlb_ps if i<2048 else (misc>>48)&63;ps_hist[ps]=ps_hist.get(ps,0)+1
  if not ((e0>>6)&1) and ((misc>>1)&1023)!=current_asid:continue
  pair_base=((misc>>13)&((1<<35)-1))<<13;pair_base&=~((1<<(ps+1))-1)
  hits=[]
  for n,va in enumerate(targets):
   if va>>(ps+1)==pair_base>>(ps+1) and ((e1 if (va>>ps)&1 else e0)&1):hits.append(n);covered.add(n)
  if hits:result['architectural_tlb'].append(dict(index=i,ps=ps,misc=misc,entry0=e0,entry1=e1,pair_base=pair_base,target_points=hits))
 result['architectural_target_coverage']=len(covered);result['architectural_valid_ps_histogram']=ps_hist
except BaseException as error:result['error']=repr(error)
finally:
 (out/'host-snapshot.json').write_text(json.dumps(result,indent=2)+'\n')
 try:gdb.execute('detach')
 except gdb.error:pass
