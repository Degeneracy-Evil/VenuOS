"""Run exact MMU-instruction calibration and counts after the confirmed IFUNC batch."""
import hashlib
import json
import os
from pathlib import Path
import shlex
import subprocess
import time

ROOT=Path('/home/wzy/Venuos')
HERE=Path(__file__).resolve().parent
PRIOR=ROOT/'venuos/logs/host-cost-20261129'
assert json.loads((ROOT/'venuos/logs/svvptc-20261129/state-v2.json').read_text())['state']=='complete'
def state(phase,**extra):
    (HERE/'state-v2.json').write_text(json.dumps(dict(state=phase,pid=os.getpid(),**extra),indent=2)+'\n')
def call(command):
    with (HERE/'commands-v2.jsonl').open('a') as log:log.write(json.dumps(list(map(str,command)))+'\n')
    subprocess.run(list(map(str,command)),cwd=ROOT,check=True)
state('ready')
try:
    prior=json.loads((PRIOR/'ifunc-linux-generic-screen/status.json').read_text())
    assert prior['state']=='complete',prior
    state('calibrating')
    plugin=HERE/'mmu-instructions.so'
    flags=shlex.split(subprocess.check_output(['pkg-config','--cflags','--libs','glib-2.0'],text=True))
    call(['cc','-std=c11','-Wall','-Wextra','-Werror','-fPIC','-shared','-I/home/wzy/opt/src/qemu-10.0.2-la-patchJuly142025/include/qemu',HERE/'plugin.c','-o',plugin,*flags])
    compiler=Path.home()/'opt/riscv64-linux-musl-cross/bin/riscv64-linux-musl-gcc'
    call([compiler,'-march=rv64im','-mabi=lp64','-mcmodel=medany','-ffreestanding','-nostdlib','-nostartfiles','-static','-no-pie','-Wl,-Ttext=0x80000000','-Wl,-e,_start',HERE/'calibration.S','-o',HERE/'calibration.elf'])
    nm=compiler.with_name('riscv64-linux-musl-nm')
    listing=subprocess.check_output([str(nm),'-n',str(HERE/'calibration.elf')],text=True)
    symbols={fields[2]:int(fields[0],16) for line in listing.splitlines() if len(fields:=line.split())==3}
    qemu=Path.home()/'opt/qemu-10.0.2/bin/qemu-system-riscv64'
    command=[str(qemu),'-machine','virt','-cpu','rv64','-bios','none','-kernel',str(HERE/'calibration.elf'),'-m','128M','-smp','1','-nographic','-no-reboot','-plugin',f'{plugin},out={HERE}/calibration-counts.json,low=0,begin_pc={symbols["marker_begin"]:x},end_pc={symbols["marker_end"]:x}']
    with (HERE/'calibration-qemu.log').open('w') as log:
        subprocess.run(command,stdout=log,stderr=subprocess.STDOUT,check=True,timeout=30)
    counts=json.loads((HERE/'calibration-counts.json').read_text())
    assert counts['started'] and counts['stopped']
    kinds=('satp_read','satp_write_instruction','sfence_global_all','sfence_global_page','sfence_asid_all','sfence_asid_page','fence_i')
    totals={kind:sum(site['count'] for site in counts['sites'] if site['kind']==kind) for kind in kinds}
    expected=dict(satp_read=1,satp_write_instruction=1,sfence_global_all=101,sfence_global_page=101,sfence_asid_all=1,sfence_asid_page=1,fence_i=1)
    assert totals==expected,(totals,expected)
    for site in counts['sites']:
        assert sum(edge['count'] for edge in site['callers'])==site['count']
        assert all(edge['cpu']==0 and int(edge['ra'],16) in (0,symbols['marker_end']) for edge in site['callers'])
    digest=hashlib.sha256(plugin.read_bytes()).hexdigest()
    (HERE/'calibration-validation.json').write_text(json.dumps(dict(actual=totals,expected=expected,plugin_sha256=digest,markers=symbols),indent=2)+'\n')
    for smoke in (True,False):
        for system in ('venuos','linux'):
            label=('smoke-' if smoke else 'full-')+system
            state('running',step=label)
            command=['python3',str(HERE/'run.py'),'--output',str(HERE/label),'--system',system,'--plugin',str(plugin)]
            if smoke:command+=['--smoke']
            with (HERE/f'{label}.log').open('w') as log:subprocess.run(command,stdout=log,stderr=subprocess.STDOUT,check=True)
            assert hashlib.sha256(plugin.read_bytes()).hexdigest()==digest
    state('complete')
except BaseException as error:
    state('failed',error=repr(error))
    raise
