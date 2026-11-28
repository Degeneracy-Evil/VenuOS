#!/usr/bin/env python3
"""Build one marker Image, then derive bit-matched inline CSR/nop variants."""
from pathlib import Path
import argparse
import copy
import difflib
import importlib
import json
import shutil
import struct
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'venuos/scripts'))
base = importlib.import_module('buildstorm-baseline')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--linux-source', type=Path, default=Path('/home/wzy/opt/src/linux-6.12.116-rv/linux-6.12.116'))
    parser.add_argument('--repeats', type=int, default=23)
    args = parser.parse_args()
    if not 1 <= args.repeats <= 64:
        parser.error('repeats must be 1..64')
    OUT, ORIGINAL, REPEATS = args.output.resolve(), args.linux_source.resolve(), args.repeats
    OUT.mkdir(parents=True, exist_ok=True)
    if (OUT/'timing/status.json').exists():
        assert json.loads((OUT/'timing/status.json').read_text())['state'] == 'complete'
    tree = OUT/'linux-inline'
    assert not tree.exists()
    subprocess.run(['cp','-a','--reflink=auto',ORIGINAL,tree],check=True)
    header = tree/'arch/riscv/include/asm/irqflags.h'
    before = header.read_text()
    assembly = ''.join('        ".4byte 0x6d100013\\n"\n' for _ in range(REPEATS))
    helper = '''
    /* Temporary diagnostic slots; t0 is clobbered in both binary variants. */
    static __always_inline void venuos_irq_probe_inline(void)
    {
        asm volatile(
            ".option push\\n.option norvc\\n"
    '''+assembly+'''        ".option pop"
            ::: "t0", "memory");
    }
    '''
    after = before.replace('#include <asm/csr.h>','#include <asm/csr.h>\n'+helper)
    after = after.replace('static inline void arch_local_irq_disable',
                          'static __always_inline void arch_local_irq_disable')
    after = after.replace('static inline unsigned long arch_local_irq_save',
                          'static __always_inline unsigned long arch_local_irq_save')
    after = after.replace('csr_clear(CSR_STATUS, SR_IE);',
                          'csr_clear(CSR_STATUS, SR_IE);\n\tvenuos_irq_probe_inline();')
    after = after.replace('return csr_read_clear(CSR_STATUS, SR_IE);',
                          'unsigned long flags = csr_read_clear(CSR_STATUS, SR_IE);\n'
                          '\n\tvenuos_irq_probe_inline();\n\treturn flags;')
    header.write_text(after)
    patch = OUT/'linux-inline.patch'
    patch.write_text(''.join(difflib.unified_diff(before.splitlines(True),after.splitlines(True),
        fromfile='a/arch/riscv/include/asm/irqflags.h',tofile='b/arch/riscv/include/asm/irqflags.h',n=0)))
    compiler = '/home/wzy/opt/riscv64-linux-musl-cross/bin/riscv64-linux-musl-'
    build = ['taskset','-c','34-65','make','-C',str(tree),'ARCH=riscv',
             'CROSS_COMPILE='+compiler,'-j32','Image']
    with (OUT/'inline-build.log').open('w') as log:
        subprocess.run(build,stdout=log,stderr=subprocess.STDOUT,check=True)
    marker, csr = bytes.fromhex('1300106d'), bytes.fromhex('f3220010')
    pattern = marker*REPEATS
    original_elf = (tree/'vmlinux').read_bytes()
    assert original_elf[:6] == b'\x7fELF\x02\x01'
    patched = bytearray(original_elf)
    phoff = struct.unpack_from('<Q',original_elf,32)[0]
    phsize, phnum = struct.unpack_from('<HH',original_elf,54)
    groups = []
    for i in range(phnum):
        kind,flags,offset,va,pa,length,memsz,align = struct.unpack_from('<IIQQQQQQ',original_elf,phoff+i*phsize)
        if kind != 1 or not flags&1:
            continue
        segment = original_elf[offset:offset+length]
        pos = 0
        while (pos := segment.find(pattern,pos)) >= 0:
            groups.append(dict(pc=hex(va+pos),elf_offset=offset+pos))
            patched[offset+pos:offset+pos+len(pattern)] = csr*REPEATS
            pos += len(pattern)
    assert len(groups)>1
    reference = json.loads((ROOT/'venuos/logs/linux-comparison-rv12-20261127/plan.json').read_text())
    saved = reference['inputs']['rv64']['linux']['manifest']
    inputs = {}
    for flavor in ('nop','csr'):
        source = OUT/'inline-input'/flavor
        frozen = source/'assets/rv64'
        frozen.mkdir(parents=True)
        (frozen/'linux.vmlinux').write_bytes(original_elf if flavor=='nop' else patched)
        shutil.copy2(tree/'.config',frozen/'linux.config')
        subprocess.run([compiler+'objcopy','-O','binary','-R','.note','-R','.note.gnu.build-id',
            '-R','.comment','-S',frozen/'linux.vmlinux',frozen/'linux.kernel'],check=True)
        asset = copy.deepcopy(saved['assets']['rv64'])
        asset['kernel_sha256'] = {p.name:base.sha256(p) for p in frozen.iterdir()}
        asset['smp'] = 12
        manifest = dict(kernel_kind='linux',linux_version='6.12.116',assets={'rv64':asset},
            diagnostic='inline-status-read',flavor=flavor,slots_per_site=REPEATS,
            slot_groups=len(groups),source_patch_sha256=base.sha256(patch))
        base.write_json(source/'manifest.json',manifest)
        inputs[flavor] = dict(directory=str(source),manifest=manifest)
    nop = (OUT/'inline-input/nop/assets/rv64/linux.kernel').read_bytes()
    read = (OUT/'inline-input/csr/assets/rv64/linux.kernel').read_bytes()
    assert nop == (tree/'arch/riscv/boot/Image').read_bytes()
    assert nop.count(pattern) == len(groups)
    assert nop.replace(pattern,csr*REPEATS) == read
    assert not read.count(pattern)
    old_config = (ORIGINAL/'.config').read_text()
    new_config = (tree/'.config').read_text()
    settings = lambda text:dict(line.split('=',1) for line in text.splitlines() if line.startswith('CONFIG_'))
    old,new = settings(old_config),settings(new_config)
    delta = {k:[old.get(k),new.get(k)] for k in old.keys()|new.keys() if old.get(k)!=new.get(k)}
    assert not delta.keys()-{'CONFIG_RUSTC_VERSION'} and old.get('CONFIG_RUST')!='y' and new.get('CONFIG_RUST')!='y'
    plan = dict(inputs=inputs,expected_placement=reference['expected_placement'],node=1,
        slots_per_site=REPEATS,groups=groups,total_static_slots=REPEATS*len(groups),config_delta=delta,
        image_difference_only_replaces_markers_with_read_instructions=True,
        marker_word='6d100013',csr_word='100022f3',build_command=build,
        source_header_sha256=base.sha256(header),source_patch_sha256=base.sha256(patch),
        prepare_sha256=base.sha256(Path(__file__)))
    base.write_json(OUT/'inline-plan.json',plan)
    print('PASS: inline source built; only marked instructions differ between Images;',len(groups),'groups',REPEATS*len(groups),'slots',flush=True)


if __name__ == '__main__':
    main()
