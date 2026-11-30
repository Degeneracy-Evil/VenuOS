from pathlib import Path
import importlib.util,json,os,socket,subprocess,threading,time
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
spec=importlib.util.spec_from_file_location('recovery',ROOT/'venuos/experiments/translation-recovery/run.py');r=importlib.util.module_from_spec(spec);spec.loader.exec_module(r)
debug=ROOT/'venuos/logs/svvptc-support-20261129/debug-tools/root';gdb=debug/'usr/bin/gdb-multiarch'
for system in ['linux','venuos']:
 port_socket=socket.socket();port_socket.bind(('127.0.0.1',0));port=port_socket.getsockname()[1];port_socket.close();os.environ['RECOVERY_GDB_PORT']=str(port)
 directory=HERE/f'la64-{system}-1';errors=[];stop=threading.Event()
 def observe():
  try:
   deadline=time.monotonic()+150
   while time.monotonic()<deadline and not stop.wait(.02):
    if (directory/'affinity.json').exists() and 'qemu-pinning: pid=' in (directory/'console.log').read_text(errors='replace'):break
   else:raise TimeoutError('no pinned emulator observed')
   affinity=json.loads((directory/'affinity.json').read_text());config=dict(directory=str(directory),probe=str(HERE.parent/'probe-la64'),qemu='/home/wzy/opt/qemu-10.0.2/bin/qemu-system-loongarch64',qemu_pid=affinity['qemu_pid'],port=port,gdb=str(gdb),gdb_data=str(debug/'usr/share/gdb'))
   path=directory/'guest-config.json';r.write(path,config);env=os.environ.copy();env['LD_LIBRARY_PATH']=str(debug/'usr/lib/x86_64-linux-gnu');env['DEBUGINFOD_URLS']=''
   command=[str(gdb),'--nx','--quiet','--batch','--data-directory='+config['gdb_data'],'-ex','set $config_path = "'+str(path)+'"','-x',str(HERE/'guest.py')]
   with (directory/'guest-gdb.log').open('w') as log:subprocess.run(command,env=env,stdout=log,stderr=subprocess.STDOUT,timeout=90,check=True)
  except BaseException as error:errors.append(repr(error))
 worker=threading.Thread(target=observe);worker.start()
 try:r.run_one(HERE,'la64',system,1,1000)
 finally:stop.set();worker.join()
 r.write(directory/'observer-status.json',dict(passed=not errors,errors=errors));assert not errors,errors
print('OBSERVATIONS_COMPLETE',flush=True)
