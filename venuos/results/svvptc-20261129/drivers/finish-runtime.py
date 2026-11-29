from pathlib import Path
import importlib,json,os,subprocess,sys
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
sys.path.insert(0,str(ROOT/'venuos/scripts'))
base=importlib.import_module('buildstorm-baseline')
timer=importlib.import_module('buildstorm-timer-experiment')
env=os.environ.copy();env.update(DWARF='1',BACKTRACE='1',AXBUILD_NO_SNAPSHOT='1');env['PATH']=str(HERE/'qemu-bin')+':'+env['PATH']
def state(value,**extra):base.write_json(HERE/'competition-runtime-state.json',dict(state=value,pid=os.getpid(),**extra))
try:
    state('freezing')
    timer.freeze(HERE/'candidate')
    path=HERE/'candidate/manifest.json';manifest=json.loads(path.read_text());manifest['measurement']='Svvptc fresh user PTE candidate; diagnostic RV64 12-vCPU shape'
    manifest['source_worktree']['dirty']=bool(subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT))
    base.write_json(path,manifest)
    for mode in ('off','on'):
        state('running',mode=mode)
        env['VENUOS_QEMU_SVVPTC']=mode
        command=['cargo','xtask','starry','test','qemu','--build-config','venuos/configs/build-riscv64-qemu-mprotect-fresh-pte.toml','--qemu-config',str(HERE/'competition-mm.toml'),'--rootfs',str(HERE/'mm-rootfs.img'),'--fixed-elf',str(HERE/'candidate/assets/rv64/starryos')]
        with (HERE/f'mm-transition-competition-{mode}.log').open('w') as log:subprocess.run(command,cwd=ROOT,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
        text=(HERE/f'mm-transition-competition-{mode}.log').read_text()
        assert 'RISC-V Svvptc new-PTE visibility: '+('enabled' if mode=='on' else 'disabled') in text
        assert 'ALL TESTS PASSED' in text and 'SVVPTC_MM_PASS' in text
    state('complete')
except BaseException as error:
    state('failed',error=repr(error));raise
