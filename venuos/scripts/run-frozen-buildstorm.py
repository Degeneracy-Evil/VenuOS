#!/usr/bin/env python3
"""Run a frozen kernel with a verified, cold private disk and official judging."""

import argparse
import ctypes
from contextlib import contextmanager
import datetime
import importlib
import json
import mmap
import os
from pathlib import Path
import subprocess
import sys
import time

base = importlib.import_module("buildstorm-baseline")


def check_hash(path, expected):
    if base.sha256(path) != expected:
        raise ValueError(f"frozen input checksum mismatch: {path}")


@contextmanager
def residency_probe(stream):
    """Inspect file-cache residency without reading or writing the mapped bytes."""
    length = os.fstat(stream.fileno()).st_size
    page_size = os.sysconf("SC_PAGESIZE")
    if not 0 < length <= ctypes.c_size_t(-1).value:
        raise ValueError("disk size does not fit a nonempty host mapping")
    vector = (ctypes.c_ubyte * ((length + page_size - 1) // page_size))()
    libc = ctypes.CDLL(None, use_errno=True)
    libc.mmap.restype = ctypes.c_void_p
    libc.mmap.argtypes = [
        ctypes.c_void_p, ctypes.c_size_t, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_long,
    ]
    libc.mincore.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_ubyte)]
    libc.munmap.argtypes = [ctypes.c_void_p, ctypes.c_size_t]
    # PROT_NONE prevents a Python buffer export from faulting in file data.
    # The FD stays open, the mapping spans length bytes, and the vector has
    # one byte per rounded-up host page. No mapped byte is dereferenced.
    address = libc.mmap(None, length, 0, mmap.MAP_PRIVATE, stream.fileno(), 0)
    if address == ctypes.c_void_p(-1).value:
        raise OSError(ctypes.get_errno(), "mmap")
    def resident_bytes():
        if libc.mincore(address, length, vector):
            raise OSError(ctypes.get_errno(), "mincore")
        return sum(value & 1 for value in vector) * page_size

    try:
        yield resident_bytes
    finally:
        if libc.munmap(address, length):
            raise OSError(ctypes.get_errno(), "munmap")


def cool_private_disk(stream, probe, output):
    history = []
    # Keep one FD and untouched mapping through cooling, inspection, and QEMU.
    # Reopening/remapping the image can repopulate its header on this host.
    for attempt in range(20):
        os.fdatasync(stream.fileno())
        os.posix_fadvise(stream.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
        time.sleep(0.1)
        remaining = probe()
        history.append(remaining)
        if remaining == 0:
            time.sleep(0.1)
            remaining = probe()
            history.append(remaining)
            if remaining == 0:
                break
        if attempt < 19:
            time.sleep(1)
    base.write_json(output / "cache-precondition.json", {
        "history_bytes": history, "remaining_bytes": remaining,
    })
    if remaining:
        raise RuntimeError("private disk must begin with no resident host pages")


def moss_boot(asset, source, image, arch):
    command = [
        asset["qemu"], "-machine", "virt", "-cpu", "rv64" if arch == "rv64" else "la464",
        "-nographic", "-m", "8G", "-smp", str(base.TARGETS[arch][1]), "-no-reboot",
        "-kernel", str(source / "assets" / arch / "starryos.bin"),
        "-drive", f"id=disk0,if=none,format=raw,file={image},snapshot=on",
    ]
    if arch == "rv64":
        command += [
            "-bios", "default", "-device", "virtio-blk-device,drive=disk0,bus=virtio-mmio-bus.0",
            "-device", "virtio-net-device,netdev=net",
        ]
    else:
        command += ["-device", "virtio-blk-pci,drive=disk0", "-device", "virtio-net-pci,netdev=net"]
    return command + ["-netdev", "user,id=net"]


def run(args):
    source, output, arch = args.source.resolve(), args.output.resolve(), args.arch
    saved = json.loads((source / "manifest.json").read_text())
    asset = saved["assets"][arch]
    kind = saved.get("kernel_kind")
    if kind not in ("starry", "moss"):
        raise ValueError("source manifest must declare kernel_kind as starry or moss")
    if kind == "starry" and not asset.get("symbol_archive_verified"):
        raise ValueError("formal StarryOS runs require a verified current symbol archive")
    if asset["smp"] != base.TARGETS[arch][1] or asset["memory"] != "8G":
        raise ValueError("frozen source does not match the competition CPU/memory shape")
    base.verify_kernel_files(source / "assets" / arch, asset)
    check_hash(Path(asset["qemu"]), asset["qemu_sha256"])
    check_hash(Path(asset["image"]), asset["image_sha256"])
    output.mkdir()
    image = output / "rootfs.img"
    subprocess.run([
        "cp", "--reflink=auto", "--sparse=always", "--", asset["image"], str(image),
    ], check=True)
    check_hash(image, asset["image_sha256"])
    asset["image"] = str(image)
    manifest = {
        "commit": saved["commit"], "kernel_kind": kind, "assets": {arch: asset},
        "started": datetime.datetime.now().astimezone().isoformat(),
        "affinity_mode": "qmp-vcpu", "requested_node": args.node,
        "measurement": "serial-same-core-official",
        "guest_command": "/bin/sh /glibc/buildstorm_testcode.sh", "official_workload": True,
        "frozen_input": {
            "directory": str(source), "manifest_sha256": base.sha256(source / "manifest.json"),
        },
    }
    # Old preparation manifests can contain inherited, unrelated provenance.
    # Copy only fields that describe this frozen kernel's declared source.
    for key in ("build_config", "build_environment", "moss_commit", "moss_patch_sha256", "source_worktree"):
        if key in saved:
            manifest[key] = saved[key]
    (output / "assets").symlink_to(source / "assets", target_is_directory=True)
    base.write_json(output / "manifest.json", manifest)
    direct = moss_boot(asset, source, image, arch) if kind == "moss" else None
    with image.open("r+b") as stream, residency_probe(stream) as probe:
        cool_private_disk(stream, probe, output)
        result = base.run_round(output, manifest, arch, 1, 7200, qemu_command=direct)
    base.verify_kernel_files(source / "assets" / arch, asset)
    check_hash(image, asset["image_sha256"])
    check_hash(Path(asset["qemu"]), asset["qemu_sha256"])
    base.write_json(output / "screen-result.json", result)
    print(json.dumps(result), flush=True)
    return 0 if result["ok"] else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--arch", choices=base.TARGETS, required=True)
    parser.add_argument("--node", type=int, required=True)
    return run(parser.parse_args())


if __name__ == "__main__":
    sys.exit(main())
