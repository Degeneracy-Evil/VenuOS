#!/usr/bin/env python3
"""Freeze firmware, audit launched bytes, then pin all vCPUs before resuming."""
import hashlib
import json
import os
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[3]
args = sys.argv[1:]
arch = os.environ['MICRO_ARCH']
prepared_path = Path(os.environ['MICRO_OUTPUT']) / 'prepared.json'
qemu = Path(json.loads(prepared_path.read_text())['qemus'][os.environ['STLB_VARIANT']][arch]['path'])
if '-smp' not in args:
    os.execv(qemu, [str(qemu), *args])
run = Path(os.environ['MICRO_RUN_DIR'])
prepared = json.loads((Path(os.environ['MICRO_OUTPUT']) / 'prepared.json').read_text())
kind = os.environ['MICRO_SYSTEM']
source = prepared['inputs'][arch][kind]
sha = lambda p: hashlib.sha256(Path(p).read_bytes()).hexdigest()
assert sha(qemu) == prepared['qemus'][os.environ['STLB_VARIANT']][arch]['sha256']
assert args[args.index('-smp') + 1] == '12'
assert args[args.index('-m') + 1] == '8G'
assert '-plugin' not in args and '-gdb' not in args
if arch == 'la64':
    args += ['-L', '/home/wzy/opt/qemu-10.0.2/share/qemu']
if arch == 'rv64':
    index = args.index('-cpu') + 1
    assert args[index] == 'rv64'
    args[index] = 'rv64,svvptc=on'
    args += ['-L', '/home/wzy/opt/qemu-10.0.2/share/qemu']
    if kind == 'venuos':
        initrd = Path(source['directory']) / 'assets/rv64/starryos.initramfs.cpio'
        assert sha(initrd) == source['manifest']['assets'][arch]['kernel_sha256']['starryos.initramfs.cpio']
        assert '-initrd' in args
        args[args.index('-initrd') + 1] = str(initrd)
    firmware = Path('/home/wzy/opt/qemu-10.0.2/share/qemu/opensbi-riscv64-generic-fw_dynamic.bin')
    assert sha(firmware) == prepared['rv_firmware_sha256']
if kind == 'venuos' and arch == 'la64':
    frozen = Path(source['directory']) / 'assets/la64'
    seen = set()
    for i, arg in enumerate(args):
        if i == 0 or args[i - 1] != '-drive':
            continue
        if 'if=pflash' in arg:
            if 'unit=0' in arg:
                args[i] = 'if=pflash,format=raw,unit=0,readonly=on,file=' + str(frozen / 'code.fd')
                seen.add('code')
            elif 'unit=1' in arg:
                args[i] = 'if=pflash,format=raw,unit=1,file=' + str(run / 'vars.fd')
                seen.add('vars')
        elif 'file=fat:rw:' in arg:
            original = Path(arg.split('file=fat:rw:', 1)[1]) / 'EFI/BOOT/BOOTLOONGARCH64.EFI'
            assert sha(original) == source['manifest']['assets'][arch]['kernel_sha256']['starryos.bin']
            args[i] = 'format=raw,file=fat:rw:' + str(run / 'esp')
            seen.add('esp')
    assert seen == {'code', 'vars', 'esp'}, seen
elif '-kernel' in args:
    kernel = Path(args[args.index('-kernel') + 1])
    expected = source['manifest']['assets'][arch]['kernel_sha256']['starryos.bin' if kind == 'venuos' else 'linux.kernel']
    assert sha(kernel) == expected
assert any('snapshot=on' in arg and str(Path(os.environ['MICRO_OUTPUT']) / ('rootfs-' + arch + '.img')) in arg for arg in args)
launched = dict(qemu=str(qemu), qemu_sha256=sha(qemu), args=args)
if '-kernel' in args:
    launched['kernel_sha256'] = sha(args[args.index('-kernel') + 1])
if '-initrd' in args:
    launched['initrd_sha256'] = sha(args[args.index('-initrd') + 1])
if kind == 'venuos' and arch == 'la64':
    launched['efi_sha256'] = sha(run / 'esp/EFI/BOOT/BOOTLOONGARCH64.EFI')
    launched['firmware_sha256'] = sha(frozen / 'code.fd')
    launched['vars_before_sha256'] = sha(run / 'vars.fd')
(run / 'qemu-actual.json').write_text(json.dumps(launched, indent=2) + '\n')
if os.environ.get('STLB_PREFLIGHT') == '1':
    args += ['-gdb', 'tcp:127.0.0.1:' + os.environ['STLB_GDB_PORT']]
(run / 'qemu-actual.json').write_text(json.dumps(dict(launched, args=args), indent=2) + '\n')
command = ['python3', str(ROOT / 'venuos/scripts/qemu_pinning.py'), '--vcpus', '12', '--node', '1', '--report', str(run / 'affinity.json'), '--', sys.executable, str(ROOT / 'venuos/experiments/cpu-mm-probes/qemu-exec.py'), str(qemu), *args]
os.execvp(command[0], command)
