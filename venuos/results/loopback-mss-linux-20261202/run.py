#!/usr/bin/env python3
"""Record the negotiated IPv4 TCP MSS on the previously tested RV64 Linux 6.12.116 kernel."""
import argparse
import importlib
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = Path(subprocess.check_output(["git", "-C", HERE, "rev-parse", "--show-toplevel"], text=True).strip())
sys.path.insert(0, str(ROOT / "venuos/experiments/loopback-tcp"))
sys.path.insert(0, str(ROOT / "venuos/scripts"))
base = importlib.import_module("buildstorm-baseline")
install = importlib.import_module("guest").install
LINUX_SHA = "447002ee91fbb0bd6dfe1b374682782a48f5e7393123f27d69439b63e52114e4"


def parse(log, native=False):
    lines = log.read_text(errors="replace").splitlines()
    def one(pattern):
        hits = [m for line in lines if (m := re.fullmatch(pattern, line))]
        if len(hits) != 1:
            raise ValueError(f"{log}: expected one {pattern}, got {len(hits)}")
        return hits[0]
    osinfo = one(r"MTU_KERNEL release=(\S+) arch=(\S+) lo_mtu=(\d+)")
    if not native and (osinfo[1].split("-")[0] != "6.12.116" or osinfo[2] != "riscv64"):
        raise ValueError("wrong Linux control")
    results = {"kernel": osinfo[1], "arch": osinfo[2], "lo_mtu": int(osinfo[3]), "tcp_info": {}, "streams": {}}
    if not native:
        handshake = one(r"MTU_WIRE syn_mss=(\d+) syn_ack_mss=(\d+)")
        results["wire"] = {"syn_mss": int(handshake[1]), "syn_ack_mss": int(handshake[2])}
    for phase in ("fresh", "after1517", "after64k"):
        results["tcp_info"][phase] = {}
        for side in ("active", "passive"):
            fields = ("maxseg", "ip_mtu", "snd_mss", "rcv_mss", "advmss", "pmtu")
            m = one(f"MTU_INFO phase={phase} side={side} " + " ".join(f"{k}=(\\d+)" for k in fields))
            results["tcp_info"][phase][side] = dict(zip(fields, map(int, m.groups())))
    for length in (1517, 65536):
        first = int(one(rf"MTU_STREAM bytes={length} first_read=(\d+)")[1])
        if not 0 < first <= length:
            raise ValueError("invalid read size")
        results["streams"][length] = {"first_read": first, "all_bytes_verified": True}
    one("MTU_DONE")
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-host", type=Path, help="parse an existing native --info-only log")
    parser.add_argument("--frozen", type=Path, help="RV64 contest disk/QEMU frozen manifest directory")
    parser.add_argument("--linux", type=Path, help="frozen RV64 Linux 6.12.116 Image")
    parser.add_argument("--probe", type=Path, help="statically compiled RV64 observe.c binary")
    parser.add_argument("--output", type=Path, help="new guest run directory")
    options = parser.parse_args()
    if options.check_host:
        print(json.dumps(parse(options.check_host, native=True), indent=2))
        return
    if not all([options.frozen, options.linux, options.probe, options.output]):
        parser.error("supply --frozen, --linux, --probe and --output for a guest measurement")
    output = options.output.resolve()
    output.mkdir(parents=True)
    stage = options.frozen.resolve()
    linux = options.linux.resolve()
    probe_binary = options.probe.resolve()
    frozen = json.loads((stage / "manifest.json").read_text())
    original = frozen["assets"]["rv64"]
    if base.sha256(Path(original["qemu"])) != original["qemu_sha256"]:
        raise ValueError("changed frozen QEMU")
    (output / "mtu-observe").symlink_to(probe_binary)
    image = install(stage, output, ["mtu-observe"])
    if base.sha256(linux) != LINUX_SHA:
        raise ValueError("changed RV64 Linux control kernel")
    env = {**os.environ, "QEMU_BIN_DIR": str(Path(original["qemu"]).parent)}
    args = [ROOT / "venuos/scripts/run-qemu.sh", "--kernel", "linux", "--arch", "rv64",
            "--image", image, "--kernel-bin", linux, "--smp", str(original["smp"]),
            "--mem", original["memory"], "--append", "root=/dev/vda rootfstype=ext4 rootwait rw console=ttyS0,115200 earlycon=sbi init=/bin/sh", "--dry-run"]
    qemu = shlex.split(subprocess.check_output(args, env=env, text=True))
    if qemu[0] != original["qemu"] or not any("snapshot=on" in x for x in qemu):
        raise ValueError("unexpected official disk/QEMU wiring")
    guest = "/bin/busybox ifconfig lo 127.0.0.1 up && /mtu-observe"
    asset = {k: v for k, v in original.items() if k not in ("kernel_sha256", "symbol_archive_verified")}
    asset.update(kernel_sha256={"Image": LINUX_SHA}, image=str(image), image_sha256=base.sha256(image))
    manifest = dict(kernel_kind="linux", assets={"rv64": asset}, affinity_mode="qmp-vcpu",
                    requested_node=frozen["requested_node"], official_workload=False, measurement="loopback MTU/MSS correctness",
                    guest_command=guest, original_image_sha256=original["image_sha256"], probe_sha256=base.sha256(probe_binary))
    base.write_json(output / "manifest.json", manifest)
    report = base.run_round(output, manifest, "rv64", 1, 120, qemu_command=qemu)
    if not report["ok"] or report["script_exit"] != 0:
        raise RuntimeError(f"guest failed; retained {output}")
    data = parse(output / "rv64-1/console.log")
    base.write_json(output / "summary.json", data)
    print(json.dumps(data, indent=2), output, sep="\n")


if __name__ == "__main__":
    main()
