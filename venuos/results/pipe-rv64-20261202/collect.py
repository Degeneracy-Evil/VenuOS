#!/usr/bin/env python3
"""Recompute all six RV64 IPC measurements from raw serial output and verify frozen inputs."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

import run


def collect(output, dest):
    read = run.read
    require = run.require
    inputs = read(output / "inputs.json")
    official = read(run.CONFIG)["architectures"]["rv64"]
    require(read(output / "status.json") == {"samples": 6, "errors": {}}, "incomplete batch")
    require(inputs["source_sha256"] == run.base.sha256(run.HERE / "probe.c"), "C source changed")
    require(inputs["smp"] == 8 and inputs["memory"] == "8G", "unexpected resources")
    for field in ("qemu_sha256", "original_disk_sha256"):
        require(inputs[field] == official[field], field)
    require(inputs["starry_kernel"] == official["kernel_sha256"], "Starry kernel")
    require(inputs["linux_sha256"] == run.LINUX_SHA, "Linux kernel")
    disk = output / inputs["private_disk"]
    guest_binary = subprocess.check_output(["debugfs", "-R", "cat /pipe-profile", disk], stderr=subprocess.DEVNULL)
    require(hashlib.sha256(guest_binary).hexdigest() == inputs["probe_sha256"], "installed RV64 probe")
    ready = read(run.HERE / "source.json")
    require(inputs["probe_sha256"] == ready["probe_sha256"], "unexpected probe")
    require(inputs["driver_sha256"] in {ready["original_driver_sha256"], run.base.sha256(run.HERE / "run.py")}, "unrecognized driver")

    samples = []
    consoles = {}
    for pair, sequence in enumerate(run.ORDER, 1):
        for system in sequence:
            attempt_files = sorted((output / f"pair-{pair}-{system}").glob("attempt-*/verified.json"))
            require(len(attempt_files) == 1, f"ambiguous verified attempt {pair}/{system}")
            attempt = attempt_files[0].parent
            frozen = read(attempt / "manifest.json")
            require(frozen["kernel_kind"] == system and frozen["affinity_mode"] == "qmp-vcpu" and
                    frozen["requested_node"] == inputs["placement"]["node"] and
                    frozen["official_workload"] is False and frozen["guest_command"] == "/pipe-profile", "manifest")
            asset = frozen["assets"]["rv64"]
            kernel = {"Image": run.LINUX_SHA} if system == "linux" else inputs["starry_kernel"]
            require(asset["kernel_sha256"] == kernel and asset["qemu_sha256"] == inputs["qemu_sha256"] and
                    asset["image_sha256"] == inputs["private_disk_sha256"] and
                    asset["smp"] == 8 and asset["memory"] == "8G", "per-boot assets")
            trial = attempt / "rv64-1"
            result = read(trial / "result.json")
            require(result["ok"] and result["script_exit"] == 0 and not result["timeout"], "result")
            actual = read(trial / "affinity.json")
            require(actual["state"] in ("pinned", "exited") and
                    all(actual[k] == v for k, v in inputs["placement"].items()), "vcpu/housekeeping pinning")
            cooling = read(attempt / "cache-precondition.json")
            require(cooling["remaining_bytes"] == 0 and cooling["history_bytes"][-2:] == [0, 0], "disk cache")
            log = trial / "console.log"
            raw = log.read_bytes()
            lines = raw.splitlines()
            require(lines.count(b"BUILDSTORM_SCRIPT_EXIT=0") == 1 and
                    not any(line.startswith(b"PIPE_FAIL") for line in lines), "serial status")
            linux_banner = any(b"Linux version 6.12.116 " in line for line in lines)
            require(linux_banner == (system == "linux"), "kernel banner")
            data = run.parse(log)
            require(data["capacity"] >= data["pipe_buf"] and data["capacity"] % data["pipe_buf"] == 0, "reported capacity")
            data.update(pair=pair, system=system, log=str(log.relative_to(output)), console_sha256=hashlib.sha256(raw).hexdigest())
            require(data == read(attempt_files[0]), "verified.json differs from raw console")
            samples.append(data)
            consoles[(pair, system)] = raw
    rebuilt = run.summarize(samples, official)
    expected = read(output / "summary.json")
    require(json.loads(json.dumps(rebuilt)) == expected, "summary differs from raw reparse")
    # Publish only after every input, result and median has been checked.
    dest.mkdir(parents=True, exist_ok=True)
    evidence = dest / "console"
    evidence.mkdir(exist_ok=True)
    for sample in samples:
        key = (sample["pair"], sample["system"])
        compressed = evidence / f"pair-{key[0]}-{key[1]}.log.gz"
        compressed.write_bytes(gzip.compress(consoles[key], mtime=0))
        sample["log"] = str(compressed.relative_to(dest))
    inputs.pop("private_disk")
    rebuilt.update(inputs=inputs, scope="Three paired RV64-only measurements on selected Starry and Linux 6.12.116. Cross-core denotes guest CPU 0/1. Guest clock includes system calls; whole-build ceiling is a conditional scenario using historical 12-vCPU counts.")
    run.base.write_json(dest / "results.json", rebuilt)


def verify_bundle(dest):
    stored = run.read(dest / "results.json")
    samples = stored["samples"]
    expected_order = [(pair, system) for pair, sequence in enumerate(run.ORDER, 1) for system in sequence]
    run.require([(row["pair"], row["system"]) for row in samples] == expected_order, "pair order or missing rounds")
    with tempfile.TemporaryDirectory() as tmp:
        log = Path(tmp) / "console.log"
        for row in samples:
            raw = gzip.decompress((dest / row["log"]).read_bytes())
            run.require(hashlib.sha256(raw).hexdigest() == row["console_sha256"], "archived serial SHA")
            run.require(raw.splitlines().count(b"BUILDSTORM_SCRIPT_EXIT=0") == 1, "archived exit status")
            log.write_bytes(raw)
            observed = run.parse(log)
            run.require(all(row[k] == value for k, value in observed.items()), "archived row differs from serial")
    selected = run.read(run.CONFIG)["architectures"]["rv64"]
    recomputed = run.summarize(samples, selected)
    for key in ("medians", "illustrative_ceiling"):
        run.require(recomputed[key] == stored[key], "archived " + key)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", type=Path, help="complete output directory, including private disk")
    parser.add_argument("--out", type=Path, required=True, help="destination for results.json and gzip serial logs")
    args = parser.parse_args()
    if args.run:
        collect(args.run.resolve(), args.out.resolve())
    verify_bundle(args.out.resolve())
