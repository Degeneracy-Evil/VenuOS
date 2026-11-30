from pathlib import Path
import hashlib,json,os,shutil,subprocess,tomllib
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
OLD=ROOT/'venuos/logs/mmu-instructions-20261129'
PLUGIN=OLD/'mmu-instructions.so'
sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
calibration=json.loads((OLD/'calibration-validation.json').read_text())
assert calibration['actual']==calibration['expected'] and sha(PLUGIN)==calibration['plugin_sha256']
image=HERE/'count-rootfs.img';shutil.copyfile(HERE/'mm-rootfs.img',image)
with (HERE/'count-rootfs-fsck.log').open('w') as log:
    checked=subprocess.run(['e2fsck','-fy',str(image)],stdout=log,stderr=subprocess.STDOUT)
assert checked.returncode in (0,1,2,3)
commands=[]
for kind,word in [('begin',0x5a100013),('end',0x5a200013)]:
    source=ROOT/f'venuos/logs/timer-sstc-20261127/counting/rv64-1/probe/count-{kind}'
    text=source.parent/f'{kind}.text'
    assert int.from_bytes(text.read_bytes()[:4],'little')==word
    header=subprocess.check_output(['readelf','-h',str(source)],text=True);assert '0x10000' in header
    commands.append(f'write {source} /svvptc-count-{kind}')
(HERE/'count-inject.commands').write_text('\n'.join(commands)+'\n')
with (HERE/'count-inject.log').open('w') as log:
    subprocess.run(['debugfs','-w','-f',str(HERE/'count-inject.commands'),str(image)],check=True,stdout=log,stderr=subprocess.STDOUT)
for kind in ('begin','end'):
    target=HERE/f'count-{kind}.readback'
    subprocess.run(['debugfs','-R',f'dump /svvptc-count-{kind} {target}',str(image)],check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
    source=ROOT/f'venuos/logs/timer-sstc-20261127/counting/rv64-1/probe/count-{kind}'
    assert target.read_bytes()==source.read_bytes()
digest=sha(image)
env=os.environ.copy();env.update(DWARF='1',BACKTRACE='1',AXBUILD_NO_SNAPSHOT='1');env['PATH']=str(HERE/'qemu-bin')+':'+env['PATH']
config=tomllib.loads((HERE/'competition-mm.toml').read_text())
results={}
for mode in ('off','on'):
    env['VENUOS_QEMU_SVVPTC']=mode
    args=[part.replace(str(HERE/'mm-rootfs.img'),str(image)) for part in config['args']]
    args+=['-plugin',str(PLUGIN)+',out='+str(HERE/f'mm-counts-{mode}.json')]
    command='/svvptc-count-begin && /usr/bin/starry-run-system-tests; rc=$?; /svvptc-count-end; end_rc=$?; if [ "$rc" -eq 0 ] && [ "$end_rc" -eq 0 ]; then echo SVVPTC_MM_PASS; else echo SVVPTC_MM_FAIL:$rc:$end_rc; fi'
    path=HERE/f'count-mm-{mode}.toml'
    path.write_text('args = '+json.dumps(args)+'\nuefi = false\nto_bin = true\ntimeout = 300\n'+'shell_check_steps = [{ shell_prefix = "root@starry:", shell_cmd = '+json.dumps(command)+', success_regex = ["(?m)^SVVPTC_MM_PASS\\\\s*$"] }]\n'+'fail_regex = '+json.dumps(config['fail_regex'])+'\n')
    cmd=['cargo','xtask','starry','test','qemu','--build-config','venuos/configs/build-riscv64-qemu-mprotect-fresh-pte.toml','--qemu-config',str(path),'--rootfs',str(image),'--fixed-elf',str(HERE/'candidate/assets/rv64/starryos')]
    with (HERE/f'mm-count-{mode}.log').open('w') as log:subprocess.run(cmd,cwd=ROOT,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
    console=(HERE/f'mm-count-{mode}.log').read_text()
    assert 'ALL TESTS PASSED' in console and 'RISC-V Svvptc new-PTE visibility: '+('enabled' if mode=='on' else 'disabled') in console
    data=json.loads((HERE/f'mm-counts-{mode}.json').read_text());assert data['started'] and data['stopped'] and data['sites']
    totals={}
    for site in data['sites']:
        assert len(site['cpus'])==4 and sum(site['cpus'])==site['count']==sum(edge['count'] for edge in site['callers'])
        for cpu in range(4):assert site['cpus'][cpu]==sum(edge['count'] for edge in site['callers'] if edge['cpu']==cpu)
        totals[site['kind']]=totals.get(site['kind'],0)+site['count']
    results[mode]=dict(totals=totals,counts_sha256=sha(HERE/f'mm-counts-{mode}.json'))
    assert sha(image)==digest
(HERE/'mm-count-summary.json').write_text(json.dumps(dict(passed=True,results=results,plugin_sha256=sha(PLUGIN),rootfs_sha256=digest,scope='same frozen competition kernel; bounded existing MM transition testcase; kernel instructions only; diagnostic times excluded'),indent=2)+'\n')
