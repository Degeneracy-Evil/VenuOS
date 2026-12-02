#!/usr/bin/env python3
"""Verify six RV64 serial runs and archive the raw syscall counts and per-boot paired medians."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

import run


def verify(dest):
    data = run.read(dest / "results.json")
    ordered = [(pair, system) for pair, order in enumerate(run.pipe.ORDER, 1) for system in order]
    run.require([(s["pair"], s["system"]) for s in data["samples"]] == ordered, "paired ordering")
    with tempfile.TemporaryDirectory() as tmp:
        log = Path(tmp) / "console.log"
        for row in data["samples"]:
            raw = gzip.decompress((dest / row["console"]).read_bytes())
            run.require(hashlib.sha256(raw).hexdigest() == row["console_sha256"], "console")
            log.write_bytes(raw)
            run.require(run.sample(log) == row["data"], "raw sample mismatch")
    run.require(data["comparison"] == run.summarize(data["samples"])["comparison"], "pair medians")


def collect(output, dest):
    run.require(run.read(output / "status.json") == {"completed": 6, "errors": {}}, "incomplete series")
    official = run.read(run.pipe.CONFIG)["architectures"]["rv64"]
    inputs = run.read(output / "inputs.json")
    run.require(inputs["source_sha256"] == run.base.sha256(run.HERE / "probe.c") and inputs["linux_sha256"] == run.pipe.LINUX_SHA, "source/Image")
    run.require(inputs["qemu_sha256"] == official["qemu_sha256"] and inputs["starry_kernel"] == official["kernel_sha256"] and inputs["original_disk_sha256"] == official["original_disk_sha256"], "official hashes")
    disk = output / inputs["private_disk"]
    binary = subprocess.check_output(["debugfs", "-R", "cat /pipe-split", disk], stderr=subprocess.DEVNULL)
    run.require(hashlib.sha256(binary).hexdigest() == inputs["probe_sha256"], "installed binary")
    rows, consoles = [], []
    for pair, order in enumerate(run.pipe.ORDER, 1):
        for system in order:
            probes = list((output / f"pair-{pair}-{system}").glob("attempt-*/verified.json"))
            run.require(len(probes) == 1, "duplicate/missing successful measurement")
            attempt = probes[0].parent
            log = attempt / "rv64-1/console.log"
            frozen = run.read(attempt / "manifest.json")
            asset = frozen["assets"]["rv64"]
            result = run.read(log.parent / "result.json")
            run.require(result["ok"] and result["script_exit"] == 0 and not result["timeout"], "exit")
            run.require(frozen["kernel_kind"] == system and frozen["guest_command"] == "/pipe-split" and not frozen["official_workload"] and asset["smp"] == 8 and asset["memory"] == "8G", "manifest")
            kernel = {"Image": inputs["linux_sha256"]} if system == "linux" else inputs["starry_kernel"]
            run.require(asset["kernel_sha256"] == kernel and asset["image_sha256"] == inputs["private_disk_sha256"] and asset["qemu_sha256"] == inputs["qemu_sha256"], "frozen assets")
            cooling = run.read(attempt / "cache-precondition.json")
            run.require(cooling["remaining_bytes"] == 0 and cooling["history_bytes"][-2:] == [0, 0], "cache")
            affinity = run.read(log.parent / "affinity.json")
            run.require(all(affinity[k] == v for k, v in inputs["placement"].items()), "host CPUs")
            record = {"system": system, "pair": pair, "console": str(log.relative_to(output)),
                      "console_sha256": run.base.sha256(log), "data": run.sample(log)}
            run.require(record == run.read(probes[0]), "raw console differs")
            rows.append(record)
            consoles.append(log.read_bytes())
    result = run.summarize(rows)
    run.require(json.loads(json.dumps(result)) == run.read(output / "summary.json"), "summary mismatch")
    (dest / "console").mkdir(parents=True, exist_ok=True)
    for record, raw in zip(rows, consoles):
        name = f"console/pair-{record['pair']}-{record['system']}.log.gz"
        (dest / name).write_bytes(gzip.compress(raw, mtime=0))
        record["console"] = name
    inputs.pop("private_disk")
    result.update(inputs=inputs, scope="RV64 only. Two repeats per boot per condition; medians paired at boot level. Syscalls refer to positive, short or interrupted payload read/write, excluding control pipes. Two user memcpy calls are a user reference, not a kernel copy or a time to subtract.")
    run.base.write_json(dest / "results.json", result)


if __name__ == "__main__":
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--run", type=Path)
    args.add_argument("--out", type=Path, required=True)
    options = args.parse_args()
    if options.run:
        collect(options.run.resolve(), options.out.resolve())
    verify(options.out.resolve())
