#!/usr/bin/env python3
"""Periodic cross-CPU pipe latency with a runnable competitor on the receiving CPU."""
import argparse
import copy
import importlib.util
import json
import re
import statistics
import subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = Path(subprocess.check_output(
    ["git", "-C", HERE, "rev-parse", "--show-toplevel"], text=True
).strip())
SPEC = importlib.util.spec_from_file_location(
    "pipe_profile", ROOT / "venuos/results/pipe-rv64-20261202/run.py"
)
pipe = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(pipe)
check = pipe.require


def quantiles(values):
    if not values:
        return None
    ordered = sorted(values)
    return {"count": len(values), "median": statistics.median(values),
            "p95": ordered[(95 * len(values) + 99) // 100 - 1], "max": ordered[-1]}


def parse(log, guest):
    lines = log.read_text(errors="replace").splitlines()
    check(not any(line.startswith("LAT_FAIL") for line in lines), "probe failed")
    meta = [match for line in lines if (match := re.fullmatch(
        r"LAT_META receiver=(\d+) competitor=(\d+) sender=(\d+) period=12000000 warm=8", line))]
    check(len(meta) == 1, "missing unique scenario header")
    receiver, worker, sender = map(int, meta[0].groups())
    check(receiver == worker and receiver != sender and (not guest or [receiver, sender] == [0, 1]),
          "CPU affinity roles")
    check(lines.count("LAT_DONE") == 1 and (not guest or lines.count("BUILDSTORM_SCRIPT_EXIT=0") == 1),
          "probe exit")
    trials = {}
    summaries, samples = 0, 0
    for line in lines:
        if line.startswith("LAT_TRIAL "):
            data = {name: int(value) for name, value in (item.split("=") for item in line.split()[1:])}
            key = (data.pop("rep"), data.pop("policy"))
            check(key not in trials and data["messages"] == 96 and min(data.values()) > 0,
                  "duplicate or incomplete trial")
            data["iterations_per_second"] = data["work_blocks"] * 1024 * 1e9 / data["work_ns"]
            trials[key] = {"progress": data, "samples": []}
            summaries += 1
        if line.startswith("LAT_SAMPLE "):
            data = {name: int(value) for name, value in (item.split("=") for item in line.split()[1:])}
            trial = trials[(data.pop("rep"), data.pop("policy"))]
            check(data["seq"] == len(trial["samples"]) and data["latency"] >= 0 and
                  data["announced"] in (0, 1) and data["sender_late"] >= 0, "invalid sample")
            trial["samples"].append(data)
            samples += 1
    check(list(trials) == [(1, 0), (1, 3), (2, 3), (2, 0), (3, 0), (3, 3)]
          and summaries == 6 and samples == 6 * 96, "incomplete counterbalanced sequence")
    output = []
    for (repetition, policy), trial in trials.items():
        actual = trial["samples"]
        check(len(actual) == 96, "per-trial sample count")
        output.append(dict(
            repetition=repetition, policy=policy, **trial,
            latency_ns=quantiles([row["latency"] for row in actual]),
            read_announced_latency_ns=quantiles([row["latency"] for row in actual if row["announced"]]),
            sender_lateness_ns=quantiles([row["sender_late"] for row in actual]),
        ))
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host-log", type=Path)
    parser.add_argument("--check-inputs", action="store_true")
    parser.add_argument("--frozen", type=Path, help="production RV64 Starry freeze, manifest and assets")
    parser.add_argument("--linux", type=Path, help="frozen Linux 6.12.116 PREEMPT_NONE Image")
    parser.add_argument("--probe", type=Path, help="static RV64 probe")
    parser.add_argument("--placement", type=Path, help="reference QMP CPU affinity JSON on this host")
    parser.add_argument("--output", type=Path, help="new raw run directory")
    args = parser.parse_args()
    if args.host_log:
        print(f"{len(parse(args.host_log, guest=False))} host trials verified")
        return
    if not all((args.frozen, args.linux, args.probe, args.placement, args.output)):
        parser.error("specify --frozen, --linux, --probe, --placement and --output")
    inputs = pipe.read(ROOT / "venuos/results/pipe-rv64-20261202/measured/results.json")["inputs"]
    reference = dict(inputs, placement={
        key: pipe.read(args.placement)[key] for key in pipe.PLACEMENT_KEYS
    })
    stage = args.frozen.resolve()
    linux = args.linux.resolve()
    manifest = pipe.read(stage / "manifest.json")
    frozen = manifest["assets"]["rv64"]
    check(frozen["kernel_sha256"] == reference["starry_kernel"], "selected RV64 kernel")
    pipe.base.verify_kernel_files(stage / "assets/rv64", frozen)
    check(pipe.base.sha256(linux) == reference["linux_sha256"] == pipe.LINUX_SHA, "Linux kernel")
    check(frozen["image_sha256"] == reference["original_disk_sha256"]
          and pipe.base.sha256(Path(frozen["qemu"])) == reference["qemu_sha256"] == frozen["qemu_sha256"]
          and frozen["smp"] == 8 and frozen["memory"] == "8G", "contest inputs")
    if args.check_inputs:
        print("both kernels, QEMU and input manifest verified")
        return
    output = args.output.resolve()
    output.mkdir(parents=True)
    print(output, flush=True)
    binary = args.probe.resolve()
    (output / "pipe-interactive").symlink_to(binary)
    disk = pipe.install(stage, output, ["pipe-interactive"])
    disk_sha = pipe.base.sha256(disk)
    results = {"systems": {}, "errors": {}, "inputs": dict(
        probe_sha256=pipe.base.sha256(binary), source_sha256=pipe.base.sha256(HERE / "probe.c"),
        original_disk_sha256=reference["original_disk_sha256"], private_disk_sha256=disk_sha,
        qemu_sha256=frozen["qemu_sha256"], smp=8, memory="8G", placement=reference["placement"],
        guest_period_ns=12000000, warm_per_trial=8,
        scope="Receiver policy only; sender and compute worker both SCHED_OTHER. Send timestamp is immediately before pipe write, receive timestamp is immediately after read. Announced means readiness was published before write, and does not prove a kernel sleep."
    )}
    for system in ("starry", "linux"):
        try:
            trial = output / system
            trial.mkdir()
            (trial / "assets").symlink_to(stage / "assets", target_is_directory=True)
            frozen_manifest = copy.deepcopy(manifest)
            asset = frozen_manifest["assets"]["rv64"]
            asset.update(image=str(disk), image_sha256=disk_sha)
            if system == "linux":
                asset["kernel_sha256"] = {"Image": pipe.LINUX_SHA}
                asset.pop("symbol_archive_verified", None)
            frozen_manifest.update(assets={"rv64": asset}, kernel_kind=system,
                                   official_workload=False, measurement="periodic pipe wake latency",
                                   affinity_mode="qmp-vcpu", requested_node=reference["placement"]["node"],
                                   guest_command="/pipe-interactive")
            pipe.base.write_json(trial / "manifest.json", frozen_manifest)
            command = pipe.command(system, asset, disk, stage, linux)
            result = pipe.base.run_round(trial, frozen_manifest, "rv64", 1, 220, qemu_command=command)
            check(result["ok"] and result["script_exit"] == 0, "guest exit")
            logs = trial / "rv64-1"
            actual = pipe.read(logs / "affinity.json")
            check(all(actual[key] == reference["placement"][key] for key in pipe.PLACEMENT_KEYS),
                  "host CPU placement")
            serial = logs / "console.log"
            results["systems"][system] = {"kernel_sha256": asset["kernel_sha256"],
                                         "rows": parse(serial, guest=True),
                                         "serial_sha256": pipe.base.sha256(serial)}
        except (ValueError, OSError, subprocess.SubprocessError) as error:
            results["errors"][system] = str(error)
        pipe.base.write_json(output / "results.json", results)
    check(not results["errors"] and len(results["systems"]) == 2,
          f"incomplete experiment: {results['errors']}")


if __name__ == "__main__":
    main()
