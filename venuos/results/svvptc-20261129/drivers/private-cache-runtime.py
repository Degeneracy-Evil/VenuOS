from pathlib import Path
import json,os,subprocess
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
env=os.environ.copy();env.update(DWARF='1',BACKTRACE='1',AXBUILD_NO_SNAPSHOT='1');env['PATH']=str(HERE/'qemu-bin')+':'+env['PATH']
config=(HERE/'competition-mm.toml').read_text().replace(str(HERE/'mm-rootfs.img'),str(HERE/'private-cache-rootfs.img')).replace('SVVPTC_MM_','SVVPTC_FILE_')
(HERE/'competition-private-cache.toml').write_text(config)
for mode in ('off','on'):
 env['VENUOS_QEMU_SVVPTC']=mode
 command=['cargo','xtask','starry','test','qemu','--build-config','venuos/configs/build-riscv64-qemu-mprotect-fresh-pte.toml','--qemu-config',str(HERE/'competition-private-cache.toml'),'--rootfs',str(HERE/'private-cache-rootfs.img'),'--fixed-elf',str(HERE/'candidate/assets/rv64/starryos')]
 with (HERE/f'private-cache-competition-{mode}.log').open('w') as log:subprocess.run(command,cwd=ROOT,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
 text=(HERE/f'private-cache-competition-{mode}.log').read_text();assert 'PRIVATE_CACHE_BACKING_PASSED' in text and 'SVVPTC_FILE_PASS' in text
 assert 'RISC-V Svvptc new-PTE visibility: '+('enabled' if mode=='on' else 'disabled') in text
(HERE/'private-cache-runtime-result.json').write_text(json.dumps(dict(passed=True,modes=['off','on'],source='existing test-private-cache-backing; same frozen competition ELF'))+'\n')
