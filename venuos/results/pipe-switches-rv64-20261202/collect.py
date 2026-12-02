#!/usr/bin/env python3
"""Recheck the Linux and Starry IPC diagnostic evidence and preserve full serial logs."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

import run


def compact(rows):
    return [{k: v for k, v in row.items() if k != "completion_bursts"} for row in rows]


def collect(output, dest):
    cfg = run.read(run.ROOT / "venuos/results/pipe-rv64-20261202/measured/results.json")["inputs"]
    assume = run.read(output / "results.json")
    status = run.read(output / "status.json")
    run.check(status == {"completed": ["starry", "linux"], "errors": {}}, "complete")
    binary = subprocess.check_output(["debugfs", "-R", "cat /pipe-attr", output / "private.img"], stderr=subprocess.DEVNULL)
    run.check(hashlib.sha256(binary).hexdigest() == assume["probe_sha256"], "installed probe")
    evidence = {"scope": assume["scope"], "probe_sha256": assume["probe_sha256"], "source_sha256": run.base.sha256(run.HERE/"probe.c"),
                "config_sha256": run.base.sha256(run.HERE / "build.toml"), "source_commit": cfg["starry_commit"],
                "linux_sha256": cfg["linux_sha256"], "qemu_sha256": cfg["qemu_sha256"], "disk_sha256": assume["disk_sha256"],
                "original_disk_sha256": cfg["original_disk_sha256"], "placement": assume["placement"], "systems": {}}
    logs = {}
    for system in ("starry", "linux"):
        stage = output / system
        manifest = run.read(stage / "manifest.json")
        trial = stage / "rv64-1"
        result = run.read(trial / "result.json")
        affinity = run.read(trial / "affinity.json")
        asset = manifest["assets"]["rv64"]
        run.check(result["ok"] and not result["timeout"] and result["script_exit"] == 0, "exit")
        run.check(all(affinity[k] == v for k, v in assume["placement"].items()), "placement")
        run.check(asset["image_sha256"] == assume["disk_sha256"] and asset["qemu_sha256"] == cfg["qemu_sha256"] and
                  asset["kernel_sha256"] == assume[system]["kernel"] and not manifest["official_workload"] and asset["smp"] == 8 and asset["memory"] == "8G", "assets")
        if system == "linux":
            run.check(asset["kernel_sha256"] == {"Image": cfg["linux_sha256"]}, "Linux Image")
        else:
            run.check(manifest["commit"] == cfg["starry_commit"] and
                      asset["kernel_sha256"]["starryos.bin"] != cfg["starry_kernel"]["starryos.bin"], "instrumented build")
        log = trial / "console.log"
        rows = run.parse(log, system)
        digest = run.base.sha256(log)
        run.check(json.loads(json.dumps(rows)) == assume[system]["rounds"] and digest == assume[system]["console_sha256"], "serial result")
        logs[system] = log.read_bytes()
        evidence["systems"][system] = {"kernel": asset["kernel_sha256"], "console_sha256": digest,
                                        "rounds": compact(rows), "log": f"{system}.log.gz"}
    dest.mkdir(exist_ok=True, parents=True)
    for system, contents in logs.items():
        (dest / f"{system}.log.gz").write_bytes(gzip.compress(contents, mtime=0))
    run.base.write_json(dest / "results.json", evidence)


def verify(dest):
    evidence = run.read(dest / "results.json")
    with tempfile.TemporaryDirectory() as tmp:
        for system in ("starry", "linux"):
            record = evidence["systems"][system]
            raw = gzip.decompress((dest / record["log"]).read_bytes())
            run.check(hashlib.sha256(raw).hexdigest() == record["console_sha256"], "console SHA")
            log = Path(tmp) / "console"
            log.write_bytes(raw)
            run.check(compact(run.parse(log, system)) == record["rounds"], "console reparse")


if __name__ == "__main__":
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--run", type=Path)
    args.add_argument("--out", type=Path, required=True)
    options = args.parse_args()
    if options.run:
        collect(options.run.resolve(), options.out.resolve())
    verify(options.out.resolve())
