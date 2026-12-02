#!/usr/bin/env python3
"""Verify and archive the original RV64 Linux loopback SYN, MSS options and read evidence."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

import run


def read(path):
    return json.loads(path.read_text())


def check(ok, label):
    if not ok:
        raise ValueError(label)


def reparse(log):
    lines = log.read_bytes().splitlines()
    check(lines.count(b"BUILDSTORM_SCRIPT_EXIT=0") == 1 and
          not any(line.startswith(b"MTU_FAIL") for line in lines), "serial status")
    data = json.loads(json.dumps(run.parse(log)))
    check(all(0 < v <= 65535 for v in data["wire"].values()), "wire MSS field range")
    for phases in data["tcp_info"].values():
        for values in phases.values():
            check(all(v > 0 for v in values.values()), "incomplete connected IPv4 socket info")
    return data


def verify_bundle(dest):
    result = read(dest / "results.json")
    recorded = gzip.decompress((dest / result["log"]).read_bytes())
    check(hashlib.sha256(recorded).hexdigest() == result["console_sha256"], "archived console SHA")
    with tempfile.TemporaryDirectory() as tmp:
        log = Path(tmp) / "console"
        log.write_bytes(recorded)
        check(reparse(log) == result["observations"], "archived observations differ from serial")


def collect(output, dest):
    cfg = read(run.ROOT / "venuos/results/contest-integration-20261202.json")["architectures"]["rv64"]
    source = read(run.HERE / "source.json")
    check(run.base.sha256(run.HERE / "observe.c") == source["source_sha256"], "C source")
    manifest = read(output / "manifest.json")
    asset = manifest["assets"]["rv64"]
    check(manifest["kernel_kind"] == "linux" and not manifest["official_workload"] and
          manifest["original_image_sha256"] == cfg["original_disk_sha256"] and
          asset["qemu_sha256"] == cfg["qemu_sha256"] and
          asset["kernel_sha256"] == {"Image": run.LINUX_SHA}, "frozen disk/QEMU/kernel identities")
    check(asset["smp"] == 8 and asset["memory"] == "8G" and
          manifest["affinity_mode"] == "qmp-vcpu" and manifest["guest_command"].endswith("&& /mtu-observe"), "measurement shape")
    disk = output / "private.img"
    binary = subprocess.check_output(["debugfs", "-R", "cat /mtu-observe", disk], stderr=subprocess.DEVNULL)
    check(hashlib.sha256(binary).hexdigest() == manifest["probe_sha256"] == source["probe_sha256"], "installed probe")
    trial = output / "rv64-1"
    status = read(trial / "result.json")
    check(status["ok"] and status["script_exit"] == 0 and not status["timeout"], "runner status")
    actual = read(trial / "affinity.json")
    check(actual["state"] in ("pinned", "exited") and actual["node"] == manifest["requested_node"] and
          len(set(actual["vcpu_cpus"])) == 8 and not set(actual["vcpu_cpus"]) & set(actual["emulator_cpus"]), "vCPU mapping")
    log = trial / "console.log"
    observed = reparse(log)
    check(observed == read(output / "summary.json"), "summary differs from serial")
    raw = log.read_bytes()
    dest.mkdir(exist_ok=True, parents=True)
    compressed = dest / "console.log.gz"
    compressed.write_bytes(gzip.compress(raw, mtime=0))
    result = {
        "scope": "One correctness observation on Linux 6.12.116 RV64 lo using the official guest disk and competition QEMU. No Starry capture, latency comparison or guarantee about TCP read boundaries.",
        "observations": observed, "qemu_sha256": asset["qemu_sha256"], "linux_sha256": run.LINUX_SHA,
        "original_disk_sha256": manifest["original_image_sha256"], "private_disk_sha256": asset["image_sha256"],
        "probe_sha256": manifest["probe_sha256"], "source_sha256": source["source_sha256"],
        "memory": asset["memory"], "smp": asset["smp"], "placement": {key: actual[key] for key in ("node", "vcpu_cpus", "emulator_cpus", "reserved_cpus")},
        "log": compressed.name, "console_sha256": hashlib.sha256(raw).hexdigest(),
    }
    run.base.write_json(dest / "results.json", result)
    verify_bundle(dest)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", type=Path, help="completed Linux measurement directory, including private.img")
    parser.add_argument("--out", type=Path, required=True, help="archive destination or existing bundle to verify")
    options = parser.parse_args()
    if options.run:
        collect(options.run.resolve(), options.out.resolve())
    else:
        verify_bundle(options.out.resolve())
