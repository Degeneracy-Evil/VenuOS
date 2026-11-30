from pathlib import Path
import importlib.util,json,os,socket,subprocess,threading,time
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent;NATIVE=HERE.parent
spec=importlib.util.spec_from_file_location('recovery',ROOT/'venuos/experiments/translation-recovery/run.py');r=importlib.util.module_from_spec(spec);spec.loader.exec_module(r)
debug=ROOT/'venuos/logs/svvptc-support-20261129/debug-tools/root';gdb=debug/'usr/bin/gdb-multiarch'
for treatment in [12,14]:
 out=HERE/f'ps{treatment}';out.mkdir();p=r.read(NATIVE/'prepared.json')
 for arch,info in p['images'].items():
  image=out/f'rootfs-{arch}.img';os.link(info['path'],image);info['path']=str(image)
 p['scope']='Paired diagnostic controls using original QEMU binary. GDB assigns only CPU0 CSR_STLBPS to '+str(treatment)+' before all timers; no GDB stops inside measured cases.';r.write(out/'prepared.json',p)
 qbin=out/'qemu-bin';qbin.mkdir()
 for name in ['qemu-system-riscv64','qemu-system-loongarch64']:(qbin/name).symlink_to(HERE/'qemu-wrapper.py')
plan=dict(state='running',completed=[]);r.write(HERE/'treatment-plan.json',plan)
for sample in range(1,4):
 for treatment in ([12,14] if sample%2 else [14,12]):
  out=HERE/f'ps{treatment}';directory=out/f'la64-linux-{sample}';errors=[];stop=threading.Event()
  sock=socket.socket();sock.bind(('127.0.0.1',0));port=sock.getsockname()[1];sock.close();os.environ['RECOVERY_GDB_PORT']=str(port)
  plan['current']=dict(sample=sample,stlb_ps=treatment);r.write(HERE/'treatment-plan.json',plan)
  def observe():
   try:
    deadline=time.monotonic()+150
    while time.monotonic()<deadline and not stop.wait(.02):
     if (directory/'affinity.json').exists() and 'qemu-pinning: pid=' in (directory/'console.log').read_text(errors='replace'):break
    else:raise TimeoutError('no pinned emulator')
    affinity=r.read(directory/'affinity.json');c=dict(directory=str(directory),probe=str(NATIVE/'probe-la64'),qemu='/home/wzy/opt/qemu-10.0.2/bin/qemu-system-loongarch64',qemu_pid=affinity['qemu_pid'],port=port,gdb=str(gdb),gdb_data=str(debug/'usr/share/gdb'),stlb_ps=treatment)
    path=directory/'guest-config.json';r.write(path,c);env=os.environ.copy();env['LD_LIBRARY_PATH']=str(debug/'usr/lib/x86_64-linux-gnu');env['DEBUGINFOD_URLS']=''
    command=[str(gdb),'--nx','--quiet','--batch','--data-directory='+c['gdb_data'],'-ex','set $config_path = "'+str(path)+'"','-x',str(HERE/'treat-guest.py')]
    with (directory/'guest-gdb.log').open('w') as log:subprocess.run(command,env=env,stdout=log,stderr=subprocess.STDOUT,timeout=90,check=True)
   except BaseException as error:errors.append(repr(error))
  worker=threading.Thread(target=observe);worker.start()
  try:r.run_one(out,'la64','linux',sample,1000)
  finally:stop.set();worker.join()
  r.write(directory/'observer-status.json',dict(passed=not errors,errors=errors));assert not errors,errors
  plan['completed'].append(str(directory));r.write(HERE/'treatment-plan.json',plan)
plan['state']='complete';r.write(HERE/'treatment-plan.json',plan);print('TREATMENT_COMPLETE',flush=True)
