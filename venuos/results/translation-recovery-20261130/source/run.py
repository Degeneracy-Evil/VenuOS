#!/usr/bin/env python3
"""Serial four-way ISA/OS screening of warm loads after MM activity."""
import argparse
import copy
import datetime
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess

HERE = Path(__file__).resolve().parent; ROOT = HERE.parents[2]
COMMON = HERE.parent/'cpu-mm-probes'
spec = importlib.util.spec_from_file_location('cpu_mm',COMMON/'run.py')
common = importlib.util.module_from_spec(spec); spec.loader.exec_module(common)
read, write, sha = common.read, common.write, common.base.sha256


def prepare(out):
    out.mkdir(parents=True,exist_ok=True); assert not (out/'prepared.json').exists()
    parent = ROOT/'venuos/logs/cpu-mm-probes-20261130/prepared.json'; old = read(parent)
    prepared = dict(inputs=copy.deepcopy(old['inputs']),rv_firmware_sha256=old['rv_firmware_sha256'],images={},binaries={},builds=[],parent_prepared=str(parent),source_commit=subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT,text=True).strip())
    for arch,prefix in [('rv64','riscv64'),('la64','loongarch64')]:
        compiler = Path.home()/f'opt/{prefix}-linux-musl-cross/bin/{prefix}-linux-musl-gcc'
        binary = out/f'probe-{arch}'
        command = [str(compiler),'-O2','-fno-tree-vectorize','-static','-pthread','-std=c11','-Wall','-Wextra','-Werror',str(HERE/'probe.c'),'-o',str(binary)]
        subprocess.run(command,check=True)
        prepared['builds'].append(dict(command=command,compiler_sha256=sha(compiler)))
        prepared['binaries'][arch] = dict(path=str(binary),sha256=sha(binary))
        previous = old['images'][arch]; source = Path(previous['path'])
        assert sha(source) == previous['sha256']
        image = out/f'rootfs-{arch}.img'; assert not image.exists()
        subprocess.run(['cp','--reflink=auto','--sparse=always','--',str(source),str(image)],check=True)
        with (out/f'fsck-{arch}.log').open('w') as log:
            subprocess.run(['e2fsck','-fn',str(image)],stdout=log,stderr=subprocess.STDOUT,check=True)
        commands = out/f'inject-{arch}.commands'
        commands.write_text(f'write {binary} /venuos-recovery\nset_inode_field /venuos-recovery mode 0100755\n')
        with (out/f'inject-{arch}.log').open('w') as log:
            subprocess.run(['debugfs','-w','-f',str(commands),str(image)],stdout=log,stderr=subprocess.STDOUT,check=True)
        dump = out/f'readback-{arch}'
        subprocess.run(['debugfs','-R',f'dump /venuos-recovery {dump}',str(image)],capture_output=True,check=True)
        assert sha(dump) == sha(binary)
        prepared['images'][arch] = dict(path=str(image),sha256=sha(image),size=image.stat().st_size,mtime_ns=image.stat().st_mtime_ns,parent=str(source),parent_sha256=previous['sha256'],original=previous['original'],original_sha256=previous['original_sha256'])
    wrappers = out/'qemu-bin'; wrappers.mkdir()
    for name in ['qemu-system-riscv64','qemu-system-loongarch64']: (wrappers/name).symlink_to(COMMON/'qemu-wrapper.py')
    prepared['sources'] = {str(p.relative_to(ROOT)):sha(p) for p in [HERE/'probe.c',HERE/'run.py',COMMON/'run.py',COMMON/'qemu-wrapper.py',COMMON/'qemu-exec.py']}
    prepared['scope'] = 'ISA/OS differential screening: identical static binary per ISA, no THP, one guest CPU, operation-only and operation+warm-user-load combinations. Thread/process peers use identical pipe round trips. Production kernels and official QEMU are unchanged.'
    write(out/'prepared.json',prepared); print('PREPARED',flush=True)


def run_one(out,arch,system,sample,rounds):
    prepared = read(out/'prepared.json')
    for path,digest in prepared['sources'].items(): assert sha(ROOT/path) == digest,path
    run = out/f'{arch}-{system}-{sample}'; run.mkdir()
    info = prepared['images'][arch]; image = Path(info['path'])
    assert image.stat().st_size == info['size'] and image.stat().st_mtime_ns == info['mtime_ns']
    assert sha(Path(prepared['binaries'][arch]['path'])) == prepared['binaries'][arch]['sha256']
    source = Path(prepared['inputs'][arch][system]['directory'])
    env = os.environ.copy(); env.update(MICRO_OUTPUT=str(out),MICRO_RUN_DIR=str(run),MICRO_ARCH=arch,MICRO_SYSTEM=system,QEMU_BIN_DIR=str(out/'qemu-bin'))
    env['PATH'] = str(out/'qemu-bin')+os.pathsep+env['PATH']
    tool = '/bin/busybox' if arch == 'rv64' else '/glibc/busybox'
    taskset = tool+(' taskset -c 0' if arch == 'rv64' else ' taskset 1')
    guest = f'{taskset} /venuos-recovery {sample} {rounds}'+'''; rc=$?; if [ "$rc" -eq 0 ]; then printf '\\nMICRO_RUN_%s\\n' PASS; else printf '\\nMICRO_RUN_%s:%s\\n' FAIL "$rc"; fi'''
    if system == 'venuos':
        if arch == 'la64':
            shutil.copytree(source/'assets/la64/esp',run/'esp'); shutil.copyfile(source/'assets/la64/vars-template.fd',run/'vars.fd')
        config = common.config(run,arch,image,guest)
        command = ['cargo','xtask','starry','test','qemu','--build-config',str(common.CONFIGS[arch]),'--qemu-config',str(config),'--rootfs',str(image),'--fixed-elf',str(source/'assets'/arch/'starryos')]
    else:
        command = [str(ROOT/'venuos/scripts/run-qemu.sh'),'--arch',arch,'--kernel','linux','--kernel-bin',str(source/'assets'/arch/'linux.kernel'),'--image',str(image),'--smp','12','--mem','8G','--append','root=/dev/vda rw console=ttyS0,115200 earlycon init=/bin/sh','--cmd','mount -t proc proc /proc; mount -t sysfs sysfs /sys; '+guest+f'; {tool} poweroff -f','--wait','10','--timeout','600','--log',str(run/'serial.log')]
    write(run/'command.json',dict(command=command,guest=guest,arch=arch,system=system,sample=sample,rounds=rounds))
    with image.open('rb') as stream,common.cold.residency_probe(stream) as cache:
        common.cold.cool_private_disk(stream,cache,run)
        code,events = common.capture(command,env,run)
    lines = [e['line'] for e in events]
    assert code == 0 and 'MICRO_ALL_PASSED' in lines and 'MICRO_RUN_PASS' in lines
    assert not any(line.startswith(('MICRO_FAIL','MICRO_RUN_FAIL')) for line in lines)
    rows = [json.loads(line.split(' ',1)[1]) for line in lines if line.startswith('MICRO_RESULT ')]
    assert len(rows) == 35 and len({r['case'] for r in rows}) == 35
    assert all(r['sample'] == sample and r['ns'] > 0 and r['operations'] == rounds for r in rows)
    assert image.stat().st_mtime_ns == info['mtime_ns']
    write(run/'results.json',dict(passed=True,arch=arch,system=system,sample=sample,rounds=rounds,rows=rows))
    return run


def main():
    parser = argparse.ArgumentParser(description=__doc__); parser.add_argument('--output',type=Path,required=True)
    sub = parser.add_subparsers(dest='action',required=True); sub.add_parser('prepare')
    matrix = sub.add_parser('matrix'); matrix.add_argument('--start',type=int,default=1); matrix.add_argument('--samples',type=int,default=1); matrix.add_argument('--rounds',type=int,default=1000)
    args = parser.parse_args(); out = args.output.resolve()
    if args.action == 'prepare': prepare(out); return
    path = out/f'batch-{args.start}-{args.start+args.samples-1}.json'; assert not path.exists()
    state = dict(state='running',started=datetime.datetime.now().astimezone().isoformat(),completed=[],rounds=args.rounds); write(path,state)
    try:
        for sample in range(args.start,args.start+args.samples):
            for arch in ['rv64','la64']:
                for system in (['linux','venuos'] if sample%2 else ['venuos','linux']):
                    state['current'] = dict(sample=sample,arch=arch,system=system); write(path,state)
                    run = run_one(out,arch,system,sample,args.rounds); state['completed'].append(str(run)); write(path,state)
        state.update(state='complete',finished=datetime.datetime.now().astimezone().isoformat()); write(path,state)
    except BaseException as error:
        state.update(state='failed',error=repr(error)); write(path,state); raise


if __name__ == '__main__': main()
