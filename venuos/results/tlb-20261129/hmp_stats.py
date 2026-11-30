"""Read built-in JIT counters outside the official script's timed interval."""
import json
from pathlib import Path
import re
import socket
import subprocess
import tempfile
import threading
import time

KEYS={'tb_flush':'TB flush count','tb_invalidate':'TB invalidate count',
      'tlb_full':'TLB full flushes','tlb_partial':'TLB partial flushes','tlb_elided':'TLB elided flushes'}

class Monitor:
    def __init__(self,path):
        self.sock=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM)
        self.sock.settimeout(15)
        self.sock.connect(str(path))
        self.greeting=self.read_prompt()
    def read_prompt(self):
        data=b''
        while b'(qemu) ' not in data:
            chunk=self.sock.recv(65536)
            if not chunk:raise RuntimeError('HMP disconnected before prompt')
            data+=chunk
        return data.decode(errors='replace')
    def jit(self):
        begin=time.monotonic_ns()
        self.sock.sendall(b'info jit\n')
        raw=self.read_prompt()
        end=time.monotonic_ns()
        counters={key:int(re.search(r'^'+re.escape(label)+r'\s+(\d+)',raw,re.M)[1]) for key,label in KEYS.items()}
        return dict(begin_ns=begin,end_ns=end,duration_s=(end-begin)/1e9,counters=counters,raw=raw)
    def close(self):self.sock.close()

def calibrate(qemu,output):
    with tempfile.TemporaryDirectory(prefix='venuos-hmp-check-') as tmp:
        sock=Path(tmp)/'hmp'
        command=[qemu,'-machine','virt','-cpu','rv64','-bios','none','-m','128M','-S','-nographic','-nodefaults','-monitor',f'unix:{sock},server=on,wait=off']
        with (output/'hmp-calibration.log').open('wb') as log:
            process=subprocess.Popen(command,stdin=subprocess.DEVNULL,stdout=log,stderr=log)
            try:
                deadline=time.monotonic()+10
                while not sock.exists():
                    if process.poll() is not None or time.monotonic()>deadline:raise RuntimeError('HMP calibration failed to boot')
                    time.sleep(.02)
                monitor=Monitor(sock)
                first,second=monitor.jit(),monitor.jit()
                assert first['counters']==second['counters']
                monitor.sock.sendall(b'quit\n');monitor.close()
                assert process.wait(timeout=10)==0
            finally:
                if process.poll() is None:process.kill();process.wait()
        (output/'hmp-calibration.json').write_text(json.dumps(dict(command=command,first=first,second=second),indent=2)+'\n')

def run(base,original,output,manifest,arch,number,timeout,**kwargs):
    calibrate(manifest['assets'][arch]['qemu'],output)
    with tempfile.TemporaryDirectory(prefix='venuos-jit-') as tmp:
        sock=Path(tmp)/'hmp'
        command=list(kwargs['qemu_command'])
        command+=['-monitor',f'unix:{sock},server=on,wait=off']
        kwargs['qemu_command']=command
        guest=manifest['guest_command']
        split=guest.rfind(' && /bin/sh /glibc/buildstorm_testcode.sh')
        assert split>=0
        probes=guest[:split]
        manifest.update(guest_command='('+probes+' && echo VENUOS_JIT_BASELINE && sleep 5 && /bin/sh /glibc/buildstorm_testcode.sh; rc=$?; echo VENUOS_JIT_FINAL; sleep 5; exit "$rc")',
                        jit_counter_scope='complete official script, including untimed setup; snapshots must be outside official T0/T1',
                        jit_counter_semantics='partial/elided count MMU-index work in tlb_flush_by_mmuidx; not TLB misses or all invalidations')
        base.write_json(output/'manifest.json',manifest)
        stop=threading.Event();snapshots={};errors=[];origin={}
        prior_sample=base.sample
        def capture_origin(pid,start,previous):
            value=round(start*1e9)
            assert origin.setdefault('ns',value)==value
            return prior_sample(pid,start,previous)
        base.sample=capture_origin
        def observe():
            monitor=None
            try:
                console=output/f'{arch}-{number}/console.log'
                while not stop.wait(.05):
                    text=console.read_text(errors='replace') if console.exists() else ''
                    if re.search(r'(?m)^VENUOS_JIT_BASELINE\r?$',text):
                        monitor=Monitor(sock);snapshots['before']=monitor.jit();break
                if not monitor:raise RuntimeError('missing JIT baseline marker')
                while not stop.wait(.05):
                    text=console.read_text(errors='replace')
                    if re.search(r'(?m)^VENUOS_JIT_FINAL\r?$',text):
                        snapshots['after']=monitor.jit();break
                if 'after' not in snapshots:raise RuntimeError('missing JIT final marker')
            except BaseException as exc:errors.append(repr(exc))
            finally:
                if monitor:monitor.close()
        worker=threading.Thread(target=observe);worker.start()
        try:result=original(output,manifest,arch,number,timeout,**kwargs)
        finally:
            stop.set();worker.join();base.sample=prior_sample
        base.write_json(output/'jit-statistics.json',dict(snapshots=snapshots,errors=errors,run_monotonic_origin_ns=origin.get('ns')))
        if not result['ok']:raise RuntimeError('guest preflight or workload failed; inspect console.log and jit-statistics.json')
        if errors:raise RuntimeError(errors)
        assert all(snapshots[phase]['duration_s']<4 for phase in ('before','after'))
        phase_begin=origin['ns']+round(result['phases']['compile_begin_s']*1e9)
        phase_end=origin['ns']+round(result['phases']['compile_end_s']*1e9)
        assert snapshots['before']['end_ns']+int(1e9)<phase_begin
        assert snapshots['after']['begin_ns']>phase_end
        audit=dict(before_margin_s=(phase_begin-snapshots['before']['end_ns'])/1e9,
                   after_margin_s=(snapshots['after']['begin_ns']-phase_end)/1e9,
                   delta={key:snapshots['after']['counters'][key]-snapshots['before']['counters'][key] for key in KEYS})
        assert all(value>=0 for value in audit['delta'].values())
        base.write_json(output/'jit-window-audit.json',audit)
        assert result['ok']
        return result
