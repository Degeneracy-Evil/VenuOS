from pathlib import Path
import json,os,subprocess
HERE=Path(__file__).resolve().parent;ROOT=Path('/home/wzy/Venuos');PRIOR=ROOT/'venuos/logs/svvptc-support-20261129'
import sys,importlib
sys.path.insert(0,str(ROOT/'venuos/scripts'));base=importlib.import_module('buildstorm-baseline');cold=importlib.import_module('run-frozen-buildstorm')
source=ROOT/'venuos/logs/linux-comparison-rv12-20261127/inputs/linux-rv64';manifest=json.loads((source/'manifest.json').read_text());base.verify_kernel_files(source/'assets/rv64',manifest['assets']['rv64'])
env=os.environ.copy();env['QEMU_BIN_DIR']=str(HERE/'qemu-bin');env['VENUOS_QEMU_SVVPTC']='on';rows=[]
for label,image,marker in [('mm','mm-rootfs.img','ALL TESTS PASSED'),('file','private-cache-rootfs.img','PRIVATE_CACHE_BACKING_PASSED')]:
 image=PRIOR/image;digest=base.sha256(image)
 guest='/usr/bin/starry-test-suit/'+('mm-transition-safety' if label=='mm' else 'test-private-cache-backing')
 command=[str(ROOT/'venuos/scripts/run-qemu.sh'),'--arch','rv64','--kernel','linux','--kernel-bin',str(source/'assets/rv64/linux.kernel'),'--image',str(image),'--smp','4','--mem','512M','--append','root=/dev/vda rw console=ttyS0,115200 earlycon init=/bin/sh','--cmd','mount -t proc proc /proc; mount -t sysfs sysfs /sys; '+guest+'; rc=$?; echo FORK_LINUX_'+label.upper()+'_RC=$rc; poweroff -f','--wait','20','--timeout','100','--log',str(HERE/('linux-'+label+'-console.log'))]
 base.write_json(HERE/('linux-'+label+'-command.json'),dict(command=command,source_manifest=manifest,rootfs_sha256=digest,env_overrides=dict(QEMU_BIN_DIR=str(HERE/'qemu-bin'),VENUOS_QEMU_SVVPTC='on')))
 with (HERE/('linux-'+label+'.log')).open('w') as log:subprocess.run(command,cwd=ROOT,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
 text=(HERE/('linux-'+label+'-console.log')).read_text(errors='replace').replace('\r','')
 assert marker in text and '\nFORK_LINUX_'+label.upper()+'_RC=0\n' in text,(label,text[-3000:])
 cold.check_hash(image,digest);rows.append(dict(test=label,passed=True,rootfs_sha256=digest,scope='Same prebuilt test program as candidate; direct Linux execution after all native timings and profile.'))
 base.write_json(HERE/'linux-functional-result.json',dict(state='running',rows=rows))
base.write_json(HERE/'linux-functional-result.json',dict(state='complete',rows=rows))
