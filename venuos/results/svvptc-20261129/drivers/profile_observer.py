"""Observe only fatal exceptions in the independent instruction-counting VM."""
from pathlib import Path
import hashlib,json,os,socket,subprocess,threading
HERE=Path(__file__).resolve().parent
sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
def run(base,output,manifest,arch,number,timeout,**kwargs):
 elf=HERE/'candidate/assets/rv64/starryos'
 rows=[line for line in (HERE/'kernel-symbols.txt').read_text().splitlines() if line.endswith('starry_kernel::task::signal::raise_signal_fatal')]
 assert len(rows)==1
 with socket.socket() as probe:probe.bind(('127.0.0.1',0));port=probe.getsockname()[1]
 (HERE/'profile-gdb.json').write_text(json.dumps(dict(port=port,elf=str(elf),elf_sha256=manifest['assets'][arch]['kernel_sha256']['starryos'],symbol_address='0x'+rows[0].split()[0]),indent=2)+'\n')
 command=list(kwargs['qemu_command']);command+=['-gdb',f'tcp:127.0.0.1:{port}'];kwargs['qemu_command']=command
 manifest['fatal_observer']=dict(gdb_port=port,driver_sha256=sha(Path(__file__)),watcher_sha256=sha(HERE/'profile-gdb-watch.py'),origin_breakpoints_enabled=(HERE/'enable-origin-breakpoints').exists(),scope='diagnostic only; no observer is used in native timing samples')
 base.write_json(output/'manifest.json',manifest)
 stop=threading.Event();status={};errors=[]
 def observe():
  process=None
  try:
   console=output/f'{arch}-{number}/console.log'
   while not stop.wait(.05):
    if console.exists() and 'OS COMP TEST GROUP START' in console.read_text(errors='replace'):break
   else:return
   root=HERE/'debug-tools/root';env=os.environ.copy();env['LD_LIBRARY_PATH']=str(root/'usr/lib/x86_64-linux-gnu');env['DEBUGINFOD_URLS']=''
   with (HERE/'profile-gdb-console.log').open('w') as log:
    process=subprocess.Popen([str(root/'usr/bin/gdb-multiarch'),'--nx','--quiet','--batch','--data-directory='+str(root/'usr/share/gdb'),'-x',str(HERE/'profile-gdb-watch.py')],stdin=subprocess.DEVNULL,stdout=log,stderr=subprocess.STDOUT,env=env)
    status['pid']=process.pid
    while process.poll() is None and not stop.wait(.05):pass
    if process.poll() is None:
     try:process.wait(timeout=5)
     except subprocess.TimeoutExpired:process.terminate();process.wait(timeout=5)
    status['returncode']=process.returncode
  except BaseException as error:errors.append(repr(error))
  finally:
   if process is not None and process.poll() is None:process.kill();process.wait()
 worker=threading.Thread(target=observe);worker.start()
 try:return base.run_round(output,manifest,arch,number,timeout,**kwargs)
 finally:
  stop.set();worker.join()
  base.write_json(output/'fatal-observer.json',dict(status=status,errors=errors,mapping_verified=(HERE/'profile-gdb-mapping.json').exists(),sigbus_captured=(HERE/'profile-sigbus-paused.json').exists()))
