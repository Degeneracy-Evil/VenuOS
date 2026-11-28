#!/usr/bin/env python3
"""Check paired callback accounting against the existing nested-call fixture."""
import argparse
import importlib
import json
from pathlib import Path
import re
import subprocess

profile=importlib.import_module('profile-irq-duration')
ROOT=profile.ROOT


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--plugin',type=Path,required=True)
    parser.add_argument('--tail',action='store_true')
    args=parser.parse_args()
    output=args.output.resolve()
    output.mkdir(parents=True,exist_ok=False)
    elf=output/'calibration.elf'
    compiler=Path.home()/'opt/riscv64-linux-musl-cross/bin/riscv64-linux-musl-gcc'
    fixture=ROOT/'venuos/probes/function-entries/calibration.S'
    if args.tail:
        text=fixture.read_text().replace('    ret\n.size test_nested', '    tail test_epilogue\n.size test_nested')
        text += '\n.section .text\n.type test_epilogue, @function\ntest_epilogue:\n    ret\n.size test_epilogue, .-test_epilogue\n'
        fixture=output/'tail-calibration.S'
        fixture.write_text(text)
    subprocess.run([compiler,'-nostdlib','-static','-no-pie','-Wl,-Ttext=0x80000000,-e,_start,--build-id=none',
        fixture,'-o',elf],check=True)
    listing=subprocess.check_output([profile.flame.timer.LLVM/'llvm-nm','-n',elf],text=True)
    symbols={s[2]:int(s[0],16) for l in listing.splitlines() if len(s:=l.split())==3}
    disasm=subprocess.check_output([profile.flame.timer.LLVM/'llvm-objdump','-d','--no-show-raw-insn',elf],text=True)
    rets=[int(m[1],16) for l in disasm.splitlines() if (m:=re.match(r'\s*([0-9a-f]+):\s+ret\s*$',l))]
    names=['test_outer','test_nested','test_leaf']
    sites=[]
    for i,name in enumerate(names):
        start=symbols[name]
        end=min([v for v in symbols.values() if v>start],default=2**64)
        sites.append(f'0 {i} {start:x}')
        returns=[p for p in rets if start<=p<end]
        if args.tail and name=='test_nested':
            pending=False
            returns=[]
            for line in disasm.splitlines():
                match=re.match(r'\s*([0-9a-f]+):\s+(.*)',line)
                if not match:continue
                if pending:
                    returns.append(int(match[1],16));pending=False
                if '<test_nested>' in match[2]:pending=True
            assert len(returns)==1
            sites.extend(f'2 {i} {p:x}' for p in returns)
        else:
            assert returns
            sites.extend(f'1 {i} {p:x}' for p in returns)
    (output/'sites.tsv').write_text('\n'.join(sites)+'\n')
    qemu=Path.home()/'opt/qemu-10.0.2/bin/qemu-system-riscv64'
    plugin=f'{args.plugin.resolve()},sites={output}/sites.tsv,out={output}/durations.json,begin=5a100013,end=5a200013,begin_pc={symbols["count_begin"]:x},end_pc={symbols["count_end"]:x}'
    command=[str(x) for x in [qemu,'-machine','virt','-cpu','rv64','-bios','none','-m','128M','-smp','1',
        '-nographic','-monitor','none','-serial','none','-kernel',elf,'-plugin',plugin]]
    subprocess.run(command,check=True,timeout=60)
    raw=json.loads((output/'durations.json').read_text())
    paths=profile.aggregate(raw)
    actual={tuple(p['path_ids']):p['completed'] for p in paths}
    assert actual=={(0,):10000,(0,1):10000,(0,2):20000,(0,1,2):10000},actual
    profile.base.write_json(output/'checked.json',dict(passed=True,expected_calls={str(k):v for k,v in actual.items()},paths=paths))
    print('paired calibration PASS: 10000 roots, 10000 nested, 30000 leaf; CPU partitions exact')


if __name__=='__main__':main()
