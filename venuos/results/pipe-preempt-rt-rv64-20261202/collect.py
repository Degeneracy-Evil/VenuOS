#!/usr/bin/env python3
"""Independently parse the PREEMPT_RT serial and compare only the matched policy probe."""
import argparse
import gzip
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = Path(subprocess.check_output(["git","-C",HERE,"rev-parse","--show-toplevel"],text=True).strip())
POLICY = ROOT / "venuos/results/pipe-wakeup-policy-rv64-20261202"
sys.path.insert(0, str(POLICY))
spec = importlib.util.spec_from_file_location("policy_collect", POLICY / "collect.py")
ref = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ref)
p = ref.run


def sha(data):
    return hashlib.sha256(data).hexdigest()


def collect(raw, dest, image):
    record = p.read(raw / "results.json")
    reference = p.read(POLICY / "measured/results.json")
    linux = reference["green"]["linux"]
    trial = raw / "rv64-1"
    log = trial / "console.log"
    state = p.read(trial / "result.json")
    asset = p.read(raw / "manifest.json")["assets"]["rv64"]
    p.check(state["ok"] and state["script_exit"] == 0 and not state["timeout"], "guest exit")
    p.check(record["console_sha256"] == p.base.sha256(log) and
            record["kernel_sha256"] == p.base.sha256(image) == asset["kernel_sha256"]["Image"], "kernel and serial")
    p.check(record["reference_console_sha256"] == linux["console_sha256"] and
            record["reference_kernel_sha256"] == p.pipe.LINUX_SHA and
            record["probe_sha256"] == reference["corrected_probe_sha256"], "PREEMPT_NONE reference")
    p.check(asset["smp"] == 8 and asset["memory"] == "8G" and
            record["original_disk_sha256"] == reference["original_disk_sha256"] and
            record["measurement_disk_sha256"] == reference["private_disk_sha256"] == asset["image_sha256"] and
            record["qemu_sha256"] == reference["qemu_sha256"] == asset["qemu_sha256"], "QEMU and storage")
    p.check(all(p.read(trial / "affinity.json")[k] == v
                for k, v in reference["placement"].items()), "same host placement")
    p.check(record["config_sha256"] == sha(gzip.decompress((HERE / "rt.config.gz").read_bytes())) ==
            p.read(HERE / "config-diff.json")["expanded_rt_sha256"], "Kconfig identity")
    p.check(record["rows"] == p.parse(log, "linux"), "serial rows against raw measurement")
    record["summary"] = ref.aggregate(record["rows"])
    record["reference_summary"] = linux["summary"]
    record["serial_gz"] = "linux-rt.log.gz"
    record["script_exit"] = state["script_exit"]
    (dest / record["serial_gz"]).write_bytes(gzip.compress(log.read_bytes(),mtime=0))
    p.base.write_json(dest / "results.json", record)


def validate(dest):
    record = p.read(dest / "results.json")
    data = gzip.decompress((dest / record["serial_gz"]).read_bytes())
    p.check(sha(data) == record["console_sha256"], "saved serial hash")
    p.check(any(line.startswith(b"Linux version 6.12.116 ") and b"PREEMPT_RT" in line
                for line in data.splitlines()), "kernel boot banner")
    p.check(re.search(rb"(?m)^#\d+ SMP PREEMPT_RT ",data) and
            data.splitlines().count(b"RT_SCHED_FEATURE_FILE_UNEXPORTED") == 1, "guest kernel identity")
    with tempfile.TemporaryDirectory() as temp:
        log = Path(temp) / "console"
        log.write_bytes(data)
        rows = p.parse(log,"linux")
        p.check(rows == record["rows"] and ref.aggregate(rows) == record["summary"], "complete policy rows")
    print("44 PREEMPT_RT windows and serial, paired PREEMPT_NONE reference validated")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--out", type=Path, default=HERE / "measured")
    args = parser.parse_args()
    if args.raw:
        if not args.image:
            parser.error("--image is required with --raw")
        args.out.mkdir(parents=True, exist_ok=True)
        collect(args.raw, args.out, args.image)
    validate(args.out)
