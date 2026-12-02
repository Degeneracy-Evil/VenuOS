#!/usr/bin/env python3
"""Collect periodic-pipe guest evidence or verify both archived serial logs offline."""
import argparse
import gzip
import hashlib
import json
import statistics
import subprocess
import tempfile
from pathlib import Path

import run

SYSTEMS = ("starry", "linux")


def summary(rows):
    result = {}
    for label, policy in (("other", 0), ("batch", 3)):
        group = [row for row in rows if row["policy"] == policy]
        samples = [sample for row in group for sample in row["samples"]]
        result[label] = {
            "per_trial_median_latency_ns": [row["latency_ns"]["median"] for row in group],
            "per_trial_p95_latency_ns": [row["latency_ns"]["p95"] for row in group],
            "per_trial_max_latency_ns": [row["latency_ns"]["max"] for row in group],
            "pooled_latency_ns": run.quantiles([row["latency"] for row in samples]),
            "pooled_sender_lateness_ns": run.quantiles([row["sender_late"] for row in samples]),
            "reads_announced_before_send": sum(row["announced"] for row in samples),
            "compute_iterations_per_second": [row["progress"]["iterations_per_second"] for row in group],
        }
    result["median_paired_latency_ratio_batch_to_other"] = statistics.median(
        batch / other for batch, other in zip(result["batch"]["per_trial_median_latency_ns"],
                                             result["other"]["per_trial_median_latency_ns"])
    )
    return result


def verify(target):
    result = run.pipe.read(target / "results.json")
    with tempfile.TemporaryDirectory() as temp:
        log = Path(temp) / "console.log"
        for system in SYSTEMS:
            entry = result["systems"][system]
            raw = gzip.decompress((target / entry["serial_gz"]).read_bytes())
            run.check(hashlib.sha256(raw).hexdigest() == entry["serial_sha256"], "serial digest")
            log.write_bytes(raw)
            rows = run.parse(log, guest=True)
            run.check(rows == entry["rows"] and summary(rows) == entry["summary"], "serial replay")


def collect(raw_dir, target):
    raw = run.pipe.read(raw_dir / "results.json")
    inputs = raw["inputs"]
    run.check(not raw["errors"] and set(raw["systems"]) == set(SYSTEMS), "complete pair")
    reference = run.pipe.read(run.ROOT / "venuos/results/pipe-rv64-20261202/measured/results.json")["inputs"]
    run.check(inputs["source_sha256"] == run.pipe.base.sha256(run.HERE / "probe.c"), "C source digest")
    run.check(inputs["qemu_sha256"] == reference["qemu_sha256"] and
              inputs["original_disk_sha256"] == reference["original_disk_sha256"], "frozen inputs")
    installed = subprocess.check_output(["debugfs", "-R", "cat /pipe-interactive", raw_dir / "private.img"],
                                        stderr=subprocess.DEVNULL)
    run.check(hashlib.sha256(installed).hexdigest() == inputs["probe_sha256"], "embedded RV binary")
    output = {"inputs": inputs, "systems": {}}
    for system in SYSTEMS:
        trial = raw_dir / system
        guest = trial / "rv64-1"
        manifest = run.pipe.read(trial / "manifest.json")
        asset = manifest["assets"]["rv64"]
        affinity = run.pipe.read(guest / "affinity.json")
        state = run.pipe.read(guest / "result.json")
        run.check(state["ok"] and not state["timeout"] and state["script_exit"] == 0, "guest status")
        run.check(all(affinity[key] == value for key, value in inputs["placement"].items()), "placement")
        kernel = reference["starry_kernel"] if system == "starry" else {"Image": reference["linux_sha256"]}
        run.check(kernel == asset["kernel_sha256"] == raw["systems"][system]["kernel_sha256"], "kernel")
        run.check(asset["smp"] == 8 and asset["memory"] == "8G" and
                  asset["qemu_sha256"] == inputs["qemu_sha256"] and
                  asset["image_sha256"] == inputs["private_disk_sha256"] and
                  manifest["guest_command"] == "/pipe-interactive" and not manifest["official_workload"],
                  "boot environment")
        serial = guest / "console.log"
        rows = run.parse(serial, guest=True)
        data = serial.read_bytes()
        digest = hashlib.sha256(data).hexdigest()
        run.check(rows == raw["systems"][system]["rows"] and digest == raw["systems"][system]["serial_sha256"],
                  "primary serial against measured rows")
        name = f"{system}.log.gz"
        (target / name).write_bytes(gzip.compress(data, mtime=0))
        output["systems"][system] = {"serial_sha256": digest, "serial_gz": name, "kernel_sha256": kernel,
                                     "script_exit": state["script_exit"], "rows": rows, "summary": summary(rows)}
    run.pipe.base.write_json(target / "results.json", output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, help="completed run.py output")
    parser.add_argument("--out", type=Path, default=Path(__file__).resolve().parent / "measured")
    args = parser.parse_args()
    if args.raw:
        args.out.mkdir(parents=True, exist_ok=True)
        collect(args.raw, args.out)
    verify(args.out)
    print(f"{args.out}: both guest serial logs, 12 trials, 1152 sequenced messages checked")
