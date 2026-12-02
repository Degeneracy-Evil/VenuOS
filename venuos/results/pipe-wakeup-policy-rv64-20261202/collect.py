#!/usr/bin/env python3
"""Archive both the musl failure and the fully validated three-kernel policy matrix."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import statistics
import subprocess
import tempfile

import run

SYSTEMS = ("native", "linux", "starry")
RED_ELF = "8f5d9dacf23f9fda88909ad064ba32dfc0b21c5edca5408f2fc93a629f6c5ab8"
GREEN_ELF = "6f12a015642eb373080fe513ff533376105445c4d00eaaf58bd15373be2407da"


def package(log, dest):
    data = log.read_bytes()
    dest.write_bytes(gzip.compress(data, mtime=0))
    return hashlib.sha256(data).hexdigest()


def aggregate(rows):
    summary = {}
    for case, repetitions in rows.items():
        result = {"duration_median_ns":statistics.median(row["ns"] for row in repetitions)}
        for key in ("actor_changes","median_writer_burst_bytes"):
            if key in repetitions[0]:
                result[key] = [row[key] for row in repetitions]
        if "global_qperf" in repetitions[0]:
            result["qperf_medians"] = {k:statistics.median(row["global_qperf"][k] for row in repetitions)
                                       for k in repetitions[0]["global_qperf"]}
        if "process_switches" in repetitions[0]:
            result["per_process_switch_medians"] = {k:statistics.median(row["process_switches"][k] for row in repetitions)
                                                     for k in repetitions[0]["process_switches"]}
        summary[case] = result
    return summary


def verify(dest):
    result = run.read(dest/"results.json")
    with tempfile.TemporaryDirectory() as tmp:
        log = Path(tmp) / "serial"
        for system in SYSTEMS:
            for phase in ("red", "green"):
                expected = result[phase][system]
                data = gzip.decompress((dest/expected["log"]).read_bytes())
                run.check(hashlib.sha256(data).hexdigest() == expected["console_sha256"], "raw serial SHA")
                if phase == "red":
                    lines = data.splitlines()
                    run.check(lines.count(b"ATTR_FAIL set fair class errno=38") == 1
                              and lines.count(b"BUILDSTORM_SCRIPT_EXIT=1") == 1 and b"ATTR_DONE" not in lines, "red serial")
                else:
                    log.write_bytes(data)
                    run.check(aggregate(run.parse(log,system)) == expected["summary"], "green reconstructed rows")
                    run.check(json.loads(json.dumps(run.parse(log,system))) == expected["rows"], "green raw rows")


def collect(green, red, dest):
    raw = run.read(green/"results.json")
    failed = run.read(red/"status.json")
    run.check(set(failed["errors"]) == set(SYSTEMS) and not failed["complete"], "three red runs")
    ref = run.read(run.ROOT/"venuos/results/pipe-rv64-20261202/measured/results.json")["inputs"]
    diagnostic = run.read(run.ROOT/"venuos/results/pipe-switches-rv64-20261202/measured/results.json")["systems"]
    result = {"scope":raw["scope"], "original_disk_sha256":raw["original_disk_sha256"],"private_disk_sha256":raw["disk_sha256"],
              "qemu_sha256":ref["qemu_sha256"],"placement":ref["placement"],"production_source":ref["starry_commit"],
              "red_probe_sha256":RED_ELF,"corrected_probe_sha256":GREEN_ELF,"source_sha256":run.base.sha256(run.HERE/"probe.c"),
              "red":{},"green":{}}
    run.check(raw["original_disk_sha256"] == ref["original_disk_sha256"], "contest disk")
    for path, digest in [(red/"private.img",RED_ELF),(green/"private.img",GREEN_ELF)]:
        embedded = subprocess.check_output(["debugfs","-R","cat /pipe-policy",path],stderr=subprocess.DEVNULL)
        run.check(hashlib.sha256(embedded).hexdigest() == digest, "installed probe")
    source_logs = []
    for system in SYSTEMS:
        expected_kernel = {"Image":run.pipe.LINUX_SHA} if system == "linux" else (
            ref["starry_kernel"] if system == "native" else diagnostic["starry"]["kernel"])
        for phase, folder in (("red",red),("green",green)):
            trial = folder/system/"rv64-1"
            manifest = run.read(folder/system/"manifest.json")
            asset = manifest["assets"]["rv64"]
            run.check(asset["kernel_sha256"] == expected_kernel and asset["qemu_sha256"] == ref["qemu_sha256"] and
                      asset["smp"] == 8 and asset["memory"] == "8G" and not manifest["official_workload"] and
                      manifest["guest_command"] == "/pipe-policy "+system,"boot inputs")
            status = run.read(trial/"result.json")
            run.check(status["script_exit"] == int(phase == "red") and not status["timeout"], "true guest exit")
            affinity = run.read(trial/"affinity.json")
            run.check(all(affinity[k] == v for k, v in ref["placement"].items()), "affinity drift")
            log = trial/"console.log"
            filename = f"{phase}-{system}.log.gz"
            source_logs.append((log,filename))
            line = {"console_sha256":run.base.sha256(log),"log":filename,"script_exit":status["script_exit"]}
            if phase == "green":
                run.check(asset["image_sha256"] == raw["disk_sha256"] and status["ok"] and raw["probe_sha256"] == GREEN_ELF, "green record")
                rows = run.parse(log,system)
                run.check(rows == raw[system]["rows"] and line["console_sha256"] == raw[system]["console_sha256"],"all raw rows")
                line.update(kernel=asset["kernel_sha256"], rows=rows, summary=aggregate(rows))
            else:
                line["image_sha256"] = asset["image_sha256"]
            result[phase][system] = line
    dest.mkdir(parents=True,exist_ok=True)
    for original, name in source_logs:
        package(original,dest/name)
    run.base.write_json(dest/"results.json",result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--green",type=Path)
    parser.add_argument("--red",type=Path)
    parser.add_argument("--out",type=Path,required=True)
    opts = parser.parse_args()
    if opts.green or opts.red:
        if not opts.green or not opts.red:
            parser.error("both inputs required")
        collect(opts.green,opts.red,opts.out)
    verify(opts.out)
