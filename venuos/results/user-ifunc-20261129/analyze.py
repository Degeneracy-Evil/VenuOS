"""Export mutually exclusive host leaf costs from completed perf recordings."""
import csv
import hashlib
import importlib
import io
import json
from pathlib import Path
import re
import subprocess
import sys

HERE=Path(__file__).resolve().parent
ROOT=HERE.parents[2]
sys.path.insert(0,str(ROOT/'venuos/scripts'))
util=importlib.import_module('analyze-host-utilization')
PERF=Path.home()/'opt/perf-tools/bin/perf'
DISPATCH={'helper_lookup_tb_ptr','cpu_get_tb_cpu_state','qht_lookup_custom','tb_htable_lookup','tb_lookup_cmp','curr_cflags','riscv_env_mmu_index','riscv_cpu_virt_mem_enabled','riscv_pm_get_pmm','cpu_exec_loop','cpu_tb_exec','tcg_qemu_tb_exec','cpu_exec','cpu_exec_setjmp','tcg_cpu_exec'}
def classify(dso,name):
    if dso.startswith('[JIT]') or dso=='[unknown]': return 'generated_or_unknown'
    if dso!='qemu-system-riscv64': return 'host_libraries'
    if name in DISPATCH: return 'tb_dispatch_and_state'
    if (name.startswith(('tlb_','riscv_cpu_tlb','get_physical_address','probe_access','address_space_ld','address_space_st','pmp_','load_helper','store_helper','io_readx','io_writex'))): return 'mmu_memory_helpers'
    if 'csr' in name or name in {'read_sstatus','write_sstatus','read_mstatus','write_mstatus'}: return 'csr_helpers'
    return 'other_qemu'

def analyze(directory):
    window=json.loads((directory/'perf-window.json').read_text())
    assert window['started']
    if window['errors']:
        assert json.loads((directory/'recovery-audit.json').read_text())['accepted']
    assert window['returncode'] in (0,-2)
    command=[str(PERF),'report','--stdio','--no-children','-s','dso,symbol','-g','none','--show-nr-samples','--show-total-period','--percent-limit','0','--field-separator','|','-i',str(directory/'host-perf.data')]
    report=subprocess.check_output(command,text=True)
    (directory/'host-leaves.txt').write_text(report)
    assert '# Total Lost Samples: 0' in report
    event=int(re.search(r'# Event count \(approx.\): (\d+)',report)[1])
    rows=[]
    for line in report.splitlines():
        if line.startswith('#') or '|' not in line: continue
        fields=[value.strip() for value in line.split('|')]
        if len(fields)<5 or not fields[0].endswith('%'): continue
        _,samples,period,dso,sym,*_=fields
        name=re.sub(r'^\[[^]]+\]\s*','',sym)
        rows.append(dict(dso=dso,symbol=name,samples=int(samples),period_ns=int(period),cpu_s_estimate=int(period)/1e9,category=classify(dso,name)))
    assert sum(row['period_ns'] for row in rows)==event
    categories={}
    for row in rows:
        slot=categories.setdefault(row['category'],dict(samples=0,cpu_s_estimate=0.))
        slot['samples']+=row['samples']
        slot['cpu_s_estimate']+=row['cpu_s_estimate']
    result=util.analyze(directory/'rv64-1')
    return dict(result=result,event_period_ns=event,samples=sum(row['samples'] for row in rows),categories=categories,leaves=rows,
                perf_sha256=hashlib.sha256((directory/'host-perf.data').read_bytes()).hexdigest(),window=window)

def main():
    results={system:analyze(HERE/f'rv64-{system}-{i}') for i,system in enumerate(('linux','venuos'),1)}
    (HERE/'analysis.json').write_text(json.dumps(results,indent=2)+'\n')
    for system,row in results.items():
        print(system,json.dumps(dict(host_cpu=row['result']['qemu_cpu_s_estimate'],perf_user_cpu=row['event_period_ns']/1e9,categories=row['categories'])))

if __name__=='__main__': main()
