"""Build the existing fixed 4096-page probe with per-worker CPU-time accounting."""
import hashlib
from pathlib import Path
import subprocess
import sys, tempfile
root,external,output=map(Path,sys.argv[1:4]);cc=sys.argv[4]
output.mkdir(parents=True,exist_ok=True)
text=(root/'venuos/experiments/fault-plan/probe.c').read_text()
def add(a,b):
    global text
    assert text.count(a)==1
    text=text.replace(a,b)
add('uint64_t sum, end;', 'uint64_t sum, end, cpu_ns;')
add('static uint64_t faults(void)', '''static uint64_t thread_cpu(void) {
    struct timespec t; require(clock_gettime(CLOCK_THREAD_CPUTIME_ID,&t)==0,"thread clock");
    return (uint64_t)t.tv_sec*1000000000+t.tv_nsec;
}
static uint64_t faults(void)''')
add('    uint64_t sum = 0;', '    uint64_t start_cpu=thread_cpu();\n    uint64_t sum = 0;')
add('    j->sum = sum;', '    j->cpu_ns=thread_cpu()-start_cpu;\n    j->sum = sum;')
add('uint64_t end=0, sum=0;', 'uint64_t end=0, sum=0, cpu=0;')
add('sum += jobs[i].sum;', 'sum += jobs[i].sum; cpu += jobs[i].cpu_ns;')
add('if (profile) report();','''printf("BATCH_PHASE_CPU workers=%d round=%d cpu_ns=%" PRIu64 "\\n",n,round,cpu);
        if (profile) report();''')
source=output/'probe.c';source.write_text(text)
elf=output/'fault-plan'
subprocess.run([cc,'-O2','-static','-fno-pie','-no-pie','-pthread','-Wall','-Wextra','-Werror',str(source),'-o',str(elf)],check=True)
disk=output/'probe.img';assert not disk.exists()
subprocess.run(['cp','--reflink=auto','--sparse=always',str(external),str(disk)],check=True)
def debug(cmd):return subprocess.check_output(['debugfs','-w','-R',cmd,str(disk)],stderr=subprocess.STDOUT,text=True)
assert 'Allocated inode:' in debug(f'write {elf.resolve()} /fault-plan')
debug('set_inode_field /fault-plan mode 0100755')
with tempfile.TemporaryDirectory(dir=output) as d:
    check=Path(d)/'readback'
    debug(f'dump /fault-plan {check.resolve()}')
    assert check.read_bytes()==elf.read_bytes()
