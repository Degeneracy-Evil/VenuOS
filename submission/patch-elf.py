#!/usr/bin/env python3
"""Rewrite the linked kernel ELF for QEMU's direct `-kernel` loader.

The Rust link keeps the kernel at its high virtual link address (the running
kernel installs page tables for that address). QEMU's RISC-V and LoongArch
direct boot paths, however, derive the physical load address from the ELF
program headers and jump to the ELF entry point. Keeping both values at the
virtual link address makes QEMU either reject the image (RISC-V: DTB placement
overflow) or jump into an unmapped high address (LoongArch).
"""

import struct
import sys

EM_LOONGARCH = 258

VIRTUAL_BASE = 0xFFFF_FFFF_8000_0000
PHYSICAL_BASES = {
    243: 0x8020_0000,  # EM_RISCV, SOMEBOOT_RISCV64_KERNEL_LOAD_PADDR default
    EM_LOONGARCH: 0x0020_0000,  # someboot Build::kernel_paddr default
}

PT_LOAD = 1


def patch(path: str) -> None:
    data = bytearray(open(path, "rb").read())
    if data[:4] != b"\x7fELF" or data[4] != 2:
        raise SystemExit(f"{path}: not an ELF64 file")

    machine = struct.unpack_from("<H", data, 18)[0]
    physical_base = PHYSICAL_BASES.get(machine)
    if physical_base is None:
        raise SystemExit(f"{path}: unsupported ELF machine {machine}")

    entry = struct.unpack_from("<Q", data, 24)[0]
    if not VIRTUAL_BASE <= entry < VIRTUAL_BASE + (1 << 32):
        raise SystemExit(f"{path}: unexpected entry 0x{entry:x}")
    struct.pack_into("<Q", data, 24, physical_base + (entry - VIRTUAL_BASE))

    phoff = struct.unpack_from("<Q", data, 32)[0]
    phentsize, phnum = struct.unpack_from("<HH", data, 54)
    patched = 0
    for index in range(phnum):
        offset = phoff + index * phentsize
        if struct.unpack_from("<I", data, offset)[0] != PT_LOAD:
            continue
        vaddr = struct.unpack_from("<Q", data, offset + 16)[0]
        if not VIRTUAL_BASE <= vaddr < VIRTUAL_BASE + (1 << 32):
            raise SystemExit(f"{path}: unexpected load address 0x{vaddr:x}")
        paddr = physical_base + (vaddr - VIRTUAL_BASE)
        struct.pack_into("<Q", data, offset + 24, paddr)
        patched += 1
    if patched == 0:
        raise SystemExit(f"{path}: no PT_LOAD segments")

    open(path, "wb").write(data)


if __name__ == "__main__":
    for name in sys.argv[1:]:
        patch(name)
        print(f"patched {name}")
