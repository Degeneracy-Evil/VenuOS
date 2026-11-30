#!/usr/bin/env python3
"""Validate the diagnostic cache model and syscall counter on real RV64 execution."""
import argparse
import hashlib
import json
from pathlib import Path
import shlex
import struct
import subprocess

HERE = Path(__file__).resolve().parent
LLVM = Path.home() / '.rustup/toolchains/nightly-2026-09-04-x86_64-unknown-linux-gnu/lib/rustlib/x86_64-unknown-linux-gnu/bin'


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def build_assembly(source, output, defines=()):
    obj = output.with_suffix('.o')
    compile_command = ['clang', '--target=riscv64-unknown-none-elf', '-march=rv64ima_zicsr_zifencei', '-mabi=lp64', *defines, '-c', str(source), '-o', str(obj)]
    subprocess.run(compile_command, check=True)
    link_command = [str(LLVM / 'rust-lld'), '-flavor', 'gnu', '-m', 'elf64lriscv', '-T', str(HERE / 'layout.ld'), '--no-relax', '-o', str(output), str(obj)]
    subprocess.run(link_command, check=True)
    return [compile_command, link_command]


def symbols(elf):
    text = subprocess.check_output([str(LLVM / 'llvm-nm'), '-n', str(elf)], text=True)
    return {parts[2]: int(parts[0], 16) for line in text.splitlines() if len(parts := line.split()) == 3}


def replace_instruction(source, target, address):
    data = bytearray(source.read_bytes())
    phoff = struct.unpack_from('<Q', data, 32)[0]
    phsize, phnum = struct.unpack_from('<HH', data, 54)
    for i in range(phnum):
        kind, flags, offset, start, physical, size, memory, alignment = struct.unpack_from('<IIQQQQQQ', data, phoff + i * phsize)
        if kind == 1 and start <= address and address + 4 <= start + size:
            where = offset + address - start
            old = struct.unpack_from('<I', data, where)[0]
            assert old & 0xfe007fff == 0x12000073
            struct.pack_into('<I', data, where, 0x13)
            target.write_bytes(data)
            return dict(address=hex(address), original_word=hex(old), replacement_word='0x13')
    raise ValueError('mutation instruction not in a load segment')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--qemu', type=Path, required=True)
    parser.add_argument('--official-qemu', type=Path, required=True)
    parser.add_argument('--qemu-source', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir()
    events = []
    translation = out / 'translation.elf'
    events += build_assembly(HERE / 'translation.S', translation)
    addresses = symbols(translation)
    mutations = {}
    for label in ('target_sfence', 'global_sfence'):
        mutations[label] = replace_instruction(translation, out / (label + '-nop.elf'), addresses[label])
    runs = []

    def run(qemu, cpu, elf, name, plugin=None):
        command = [str(qemu), '-machine', 'virt', '-bios', 'none', '-nographic', '-m', '128M', '-smp', '1', '-cpu', cpu, '-kernel', str(elf)]
        if plugin:
            command += ['-plugin', plugin]
        log = out / (name + '.log')
        try:
            result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=20)
        except subprocess.TimeoutExpired as error:
            log.write_bytes(error.stdout or b'')
            (out / 'failure.json').write_text(json.dumps(dict(name=name, command=command, timeout=True, elf_sha256=sha(elf)), indent=2) + '\n')
            raise
        log.write_bytes(result.stdout)
        runs.append(dict(name=name, command=command, returncode=result.returncode, log_sha256=sha(log), elf_sha256=sha(elf)))
        (out / 'progress.json').write_text(json.dumps(runs, indent=2) + '\n')
        return result

    for mode in ('off', 'on'):
        result = run(args.qemu, 'rv64,x-sfence-page=' + mode, translation, 'translation-' + mode)
        assert result.returncode == 0 and b'SFENCE_MODEL_PASS' in result.stdout and b'SFENCE_MODEL_FAIL' not in result.stdout
        assert result.stdout.count(b'SFENCE_OTHER_' + (b'RETAINED' if mode == 'on' else b'EVICTED')) == 2
        result = run(args.qemu, 'rv64,x-sfence-page=' + mode, out / 'target_sfence-nop.elf', 'target-mutant-' + mode)
        assert result.returncode != 0 and b'SFENCE_MODEL_FAIL' in result.stdout
    result = run(args.qemu, 'rv64,x-sfence-page=on', out / 'global_sfence-nop.elf', 'global-mutant-on')
    assert result.returncode != 0 and b'SFENCE_MODEL_FAIL' in result.stdout

    plugin = out / 'syscalls.so'
    flags = shlex.split(subprocess.check_output(['pkg-config', '--cflags', '--libs', 'glib-2.0'], text=True))
    command = ['cc', '-std=c11', '-O2', '-shared', '-fPIC', '-Wall', '-Wextra', '-Werror', '-I' + str(args.qemu_source / 'include/qemu'), str(HERE / 'syscalls.c'), '-o', str(plugin), *flags]
    subprocess.run(command, check=True)
    events.append(command)
    validations = []
    for machine in (False, True):
        label = 'machine' if machine else 'user'
        elf = out / ('syscalls-' + label + '.elf')
        events += build_assembly(HERE / 'syscall-calibration.S', elf, ('-DMACHINE_ONLY',) if machine else ())
        entries = symbols(elf)
        counts = out / ('counts-' + label + '.json')
        result = run(args.official_qemu, 'rv64', elf, 'counter-' + label,
                     f'{plugin},out={counts},begin_pc={entries["marker_begin"]:x},end_pc={entries["marker_end"]:x}')
        assert result.returncode == 0
        data = json.loads(counts.read_text())
        assert data['started'] and data['stopped'] and data['pending'] == data['collisions'] == 0
        cpu, = data['cpus']
        if machine:
            assert cpu['syscalls'] == [] and cpu['overflow'] == cpu['returns'] == 0
            assert cpu['ecall_by_priv'] == [0, 0, 0, 9]
            assert cpu['instructions_by_priv'][3][1:3] == [1, 1]
            assert cpu['instructions_by_priv'][3][5] == 1
            assert data['clone_outcomes'] == []
        else:
            assert {r['nr']: r['count'] for r in cpu['syscalls']} == {220: 1, 435: 3, 222: 1, 221: 1, 63: 2}
            assert cpu['ecall_by_priv'] == [9, 0, 0, 0] and cpu['overflow'] == 1
            assert cpu['clone3_unreadable'] == 1 and cpu['clone3_short'] == 0
            assert cpu['returns'] == 4 and cpu['ignored_child_returns'] == 1
            assert cpu['instructions_by_priv'][0][5] == 1
            assert cpu['mmap_prot_flags'] == [{'key': '0x500000022', 'count': 1}]
            outcomes = {(r['nr'], r['flags']): (r['entries'], r['successes'], r['failures']) for r in data['clone_outcomes']}
            assert outcomes == {(220, '0x4111'): (1, 1, 0), (435, '0x4100'): (1, 1, 0), (435, '0x5100'): (1, 0, 1)}
            rejected = next(r for r in data['clone_outcomes'] if r['nr'] == 435 and r['flags'] == '0x5100')
            assert rejected['errors'] == [{'key': '0x26', 'count': 1}]
        validations.append(dict(kind=label, passed=True, counts_sha256=sha(counts)))
    (out / 'result.json').write_text(json.dumps(dict(passed=True, runs=runs, mutations=mutations,
        counter_validations=validations, commands=events, plugin_sha256=sha(plugin),
        source_sha256={p.name: sha(p) for p in (HERE / 'syscalls.c', HERE / 'translation.S', HERE / 'syscall-calibration.S', HERE / 'layout.ld')},
        qemu_sha256=sha(args.qemu), official_qemu_sha256=sha(args.official_qemu)), indent=2) + '\n')
    print('SFENCE_MODEL_AND_SYSCALL_CALIBRATION_PASS')


if __name__ == '__main__':
    main()
