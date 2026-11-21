#!/usr/bin/env python3
"""Run the mapped-file lifecycle test through xtask on a disposable official disk."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[3]
ARCHES = {"la64": ("loongarch64", 12), "rv64": ("riscv64", 8)}


def checked(*args, **kwargs):
    return subprocess.run(*args, check=True, **kwargs)


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=ARCHES, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    full, cpus = ARCHES[args.arch]
    binary = output / "test"
    checked([f"{full}-linux-musl-gcc", "-static", "-std=c11", "-O2", "-Wall", "-Wextra",
             "-Werror", str(Path(__file__).with_name("main.c")), "-o", str(binary)])
    headers = subprocess.check_output(["readelf", "-lW", binary], text=True)
    if "INTERP" in headers:
        raise RuntimeError("test must be statically linked")
    original = Path.home() / f"sdcard-{'la' if args.arch == 'la64' else 'rv'}-pub.img"
    image = output / "rootfs.img"
    checked(["cp", "--reflink=auto", "--sparse=always", "--", original, image])
    # Replay the official disk's pending journal before offline injection.
    with (output / "fsck.log").open("w") as log:
        result = subprocess.run(["e2fsck", "-fy", image], stdout=log, stderr=subprocess.STDOUT)
    if result.returncode not in (0, 1, 2, 3):
        raise RuntimeError(f"disposable image fsck failed: {result.returncode}")
    with (output / "inject.log").open("w") as log:
        for command in (f"write {binary} /venuos-fault-batch",
                        "set_inode_field /venuos-fault-batch mode 0100755",
                        f"dump /venuos-fault-batch {output / 'test.check'}"):
            checked(["debugfs", "-w", image, "-R", command], stdout=log, stderr=subprocess.STDOUT)
    if digest(binary) != digest(output / "test.check"):
        raise RuntimeError("injected test differs")
    config = output / "qemu.toml"
    qemu_args = ["-machine", "virt", "-cpu", "la464" if args.arch == "la64" else "rv64",
                 "-nographic", "-m", "8G", "-smp", str(cpus),
                 "-device", "nvme,drive=disk0,serial=venuos,max_ioqpairs=64,msix_qsize=65",
                 "-drive", f"id=disk0,if=none,format=raw,file={image}",
                 "-device", "virtio-net-pci,netdev=net0", "-netdev", "user,id=net0"]
    config.write_text("args = " + json.dumps(qemu_args) + "\n" +
                      f"uefi = {'true' if args.arch == 'la64' else 'false'}\n" +
                      "to_bin = true\n" +
                      "fail_regex = ['(?m)^FAULT_BATCH_FAILED', '(?i)\\bpanic(?:ked)?\\b']\n" +
                      "timeout = 240\n\n[[shell_check_steps]]\n" +
                      'shell_prefix = "#"\n' +
                      "shell_cmd = " + json.dumps(
                          "/venuos-fault-batch; test $? -eq 0 || echo FAULT_BATCH_''FAILED_EXIT") + "\n" +
                      "success_regex = ['(?m)^FAULT_BATCH_PASSED\\s*$']\n")
    command = ["cargo", "xtask", "starry", "test", "qemu", "--build-config",
             ROOT / f"venuos/configs/build-{full}-qemu-fault-around-batch.toml",
             "--qemu-config", config, "--rootfs", image]
    (output / "inputs.json").write_text(json.dumps(dict(
        commit=subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        source_sha256=digest(Path(__file__).with_name("main.c")),
        runner_sha256=digest(Path(__file__)), binary_sha256=digest(binary),
        command=list(map(str, command))), indent=2) + "\n")
    checked(command, cwd=ROOT)


if __name__ == "__main__":
    main()
