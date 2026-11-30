"""Read every vCPU's STLBPS after boot, in a separate untimed preflight."""
import json
from pathlib import Path
import gdb

config = json.loads(Path(gdb.convenience_variable('config_path').string()).read_text())
result = dict(read_only=True, cpus=[])
try:
    gdb.execute('set pagination off')
    gdb.execute('set confirm off')
    gdb.execute('file '+config['qemu'])
    gdb.execute('attach '+str(config['pid']))
    cpu = gdb.parse_and_eval('cpus_queue.tqh_first')
    while int(cpu):
        env = cpu.cast(gdb.lookup_type('LoongArchCPU').pointer())['env']
        result['cpus'].append(dict(index=int(cpu['cpu_index']), stlbps=int(env['CSR_STLBPS'])))
        cpu = cpu['node']['tqe_next']
    result['passed'] = (sorted(row['index'] for row in result['cpus'])==list(range(12)) and
                        all(row['stlbps']==config['expected'] for row in result['cpus']))
except BaseException as error:
    result.update(passed=False, error=repr(error))
finally:
    (Path(config['directory'])/'host-state.json').write_text(json.dumps(result,indent=2)+'\n')
    try:
        gdb.execute('detach')
    except gdb.error:
        pass
