#!/usr/bin/env python3
"""Compare RV64 working-set, syscall size and process placement for anonymous pipe I/O."""
import argparse
import copy
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import statistics
import sys

HERE = Path(__file__).resolve().parent
ROOT = Path(subprocess.check_output(["git", "-C", HERE, "rev-parse", "--show-toplevel"], text=True).strip())
previous = ROOT / "venuos/results/pipe-rv64-20261202/run.py"
spec = importlib.util.spec_from_file_location("pipe_reference", previous)
pipe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pipe)
base = pipe.base
read = pipe.read
require = pipe.require
TOTAL = 1048576
BLOCKS = ((64, 64), (4096, 4096), (32768, 32768), (4096, 32768), (32768, 4096))
MODES = ("one_task", "peer_same", "peer_cross")


def sample(log, native=False):
    lines = log.read_text(errors="replace").splitlines()
    def unique(pattern):
        matches = [m for line in lines if (m := re.fullmatch(pattern, line))]
        require(len(matches) == 1, f"{log}: expected exactly one match for {pattern}")
        return matches[0]
    meta = unique(r"SPLIT_META parent=(\d+) cross=(\d+) align=4096 warm=131072 bytes=1048576 reps=2")
    cpus = list(map(int, meta.groups()))
    require(cpus[0] != cpus[1] and (native or cpus == [0, 1]), "unexpected CPUs")
    unique("SPLIT_DONE")
    require(not any(line.startswith("SPLIT_FAIL") for line in lines), "guest failure")
    if not native:
        unique("BUILDSTORM_SCRIPT_EXIT=0")
    require(sum(line.startswith("SPLIT_ROW ") for line in lines) == 30, "payload sample count")
    require(sum(line.startswith("SPLIT_COPY ") for line in lines) == 6, "user copy sample count")
    measured = {}
    user_copy = {}
    fields = ("ns", "wcalls", "wshort", "wintr", "rcalls", "rshort", "rintr", "capacity")
    for rep in (1, 2):
        for write_block, read_block in BLOCKS:
            for mode in MODES:
                key = f"{mode}-{write_block}-{read_block}"
                prefix = f"SPLIT_ROW rep={rep} mode={mode} w={write_block} r={read_block} bytes={TOTAL}"
                record = unique(prefix + " " + " ".join(f"{field}=(\\d+)" for field in fields))
                row = dict(zip(fields, map(int, record.groups())))
                require(row["capacity"] >= max(write_block, read_block) and row["ns"] > 0, key)
                require(row["wcalls"] == TOTAL // write_block + row["wshort"] + row["wintr"], "write syscall accounting")
                require(row["rcalls"] == TOTAL // read_block + row["rshort"] + row["rintr"], "read syscall accounting")
                measured.setdefault(key, []).append(row)
        for block in (64, 4096, 32768):
            ns = int(unique(rf"SPLIT_COPY rep={rep} block={block} bytes={TOTAL} ns=(\d+)")[1])
            require(ns > 0, "copy control elapsed")
            user_copy.setdefault(str(block), []).append(ns)
    return {"cpus": cpus, "bytes_per_run": TOTAL, "pipe": measured, "user_copy_ns": user_copy}


def prepare(output, stage, linux, binary, placement):
    source = read(stage / "manifest.json")
    reference = read(ROOT / "venuos/results/pipe-rv64-20261202/measured/results.json")["inputs"]
    asset = source["assets"]["rv64"]
    require(reference["starry_kernel"] == asset["kernel_sha256"], "selected Starry")
    require(reference["linux_sha256"] == base.sha256(linux) == pipe.LINUX_SHA, "Linux Image")
    base.verify_kernel_files(stage / "assets/rv64", asset)
    require(base.sha256(Path(asset["qemu"])) == reference["qemu_sha256"] == asset["qemu_sha256"], "competition QEMU")
    require(asset["image_sha256"] == reference["original_disk_sha256"] and asset["memory"] == "8G" and asset["smp"] == 8, "official disk/resources")
    inputs = {k: reference[k] for k in ("starry_commit", "starry_kernel", "linux_sha256", "qemu_sha256",
                                          "original_disk_sha256", "smp", "memory", "placement")}
    inputs["placement"] = {key: placement[key] for key in pipe.PLACEMENT_KEYS}
    inputs.update(source_sha256=base.sha256(HERE / "probe.c"), probe_sha256=base.sha256(binary),
                  driver_sha256=base.sha256(HERE / "run.py"), previous_driver_sha256=base.sha256(previous))
    path = output / "inputs.json"
    if path.exists():
        saved = read(path)
        require(all(saved[k] == v for k, v in inputs.items()), "changed input: choose a fresh output")
        disk = output / saved["private_disk"]
        require(base.sha256(disk) == saved["private_disk_sha256"], "changed measurement disk")
        return source, saved, disk
    directory = output / f"disk-{len(list(output.glob('disk-*'))) + 1}"
    directory.mkdir()
    (directory / "pipe-split").symlink_to(binary)
    disk = pipe.install(stage, directory, ["pipe-split"])
    inputs.update(private_disk=str(disk.relative_to(output)), private_disk_sha256=base.sha256(disk))
    base.write_json(path, inputs)
    return source, inputs, disk


def run_one(output, pair, system, original, inputs, disk, stage, linux):
    path = output / f"pair-{pair}-{system}"
    path.mkdir(exist_ok=True)
    completed = list(path.glob("attempt-*/verified.json"))
    require(len(completed) <= 1, "ambiguous attempts")
    if completed:
        log = completed[0].parent / "rv64-1/console.log"
        saved = read(completed[0])
        require(base.sha256(log) == saved["console_sha256"] and sample(log) == saved["data"], "changed successful attempt")
        return saved
    attempt = path / f"attempt-{len(list(path.glob('attempt-*'))) + 1}"
    attempt.mkdir()
    (attempt / "assets").symlink_to(stage / "assets", target_is_directory=True)
    manifest = copy.deepcopy(original)
    asset = manifest["assets"]["rv64"]
    manifest["assets"] = {"rv64": asset}
    asset.update(image=str(disk), image_sha256=inputs["private_disk_sha256"])
    if system == "linux":
        asset["kernel_sha256"] = {"Image": pipe.LINUX_SHA}
        asset.pop("symbol_archive_verified", None)
    manifest.update(official_workload=False, guest_command="/pipe-split", kernel_kind=system,
                    measurement="RV64 pipe granularity and process placement", affinity_mode="qmp-vcpu",
                    requested_node=inputs["placement"]["node"])
    base.write_json(attempt / "manifest.json", manifest)
    qemu = pipe.command(system, asset, disk, stage, linux)
    with disk.open("r+b") as stream, pipe.cold.residency_probe(stream) as inspect:
        pipe.cold.cool_private_disk(stream, inspect, attempt)
        result = base.run_round(attempt, manifest, "rv64", 1, 240, qemu_command=qemu)
    require(result["ok"] and result["script_exit"] == 0, f"{system} failed; see {attempt}")
    raw = attempt / "rv64-1"
    actual = read(raw / "affinity.json")
    require(all(actual[k] == v for k, v in inputs["placement"].items()), "physical affinity")
    log = raw / "console.log"
    recorded = {"system": system, "pair": pair, "data": sample(log),
                "console": str(log.relative_to(output)), "console_sha256": base.sha256(log)}
    base.write_json(attempt / "verified.json", recorded)
    return recorded


def summarize(trials):
    by_case = {}
    for record in trials:
        groups = {key: [rep["ns"] for rep in rows] for key, rows in record["data"]["pipe"].items()}
        groups.update({"memcpy2-" + key: ns for key, ns in record["data"]["user_copy_ns"].items()})
        for case, ns in groups.items():
            by_case.setdefault(case, {}).setdefault(record["system"], []).append(statistics.median(ns))
    ratios = {}
    for case, systems in by_case.items():
        pairs = [s / l for s, l in zip(systems["starry"], systems["linux"])]
        ratios[case] = {"paired_starry_over_linux": pairs, "paired_median": statistics.median(pairs),
                        "ns_per_MiB_by_pair": systems}
    return {"bytes_per_transfer": TOTAL, "guest_repeats_per_condition": 2, "order": pipe.ORDER, "samples": trials, "comparison": ratios}


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--check-host", type=Path, help="parse a native smoke-test log without launching a VM")
    args.add_argument("--output", type=Path, default=HERE / "output", help="new or resumable measurement directory")
    args.add_argument("--frozen", type=Path, help="Starry competition freeze")
    args.add_argument("--linux", type=Path, help="Linux RV64 Image")
    args.add_argument("--probe", type=Path, help="RV64 static probe")
    args.add_argument("--placement", type=Path, help="host reference affinity.json")
    options = args.parse_args()
    if options.check_host:
        print(json.dumps(sample(options.check_host, native=True)))
        return
    output = options.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    if not all([options.frozen, options.linux, options.probe, options.placement]):
        args.error("supply --frozen, --linux, --probe and --placement")
    stage, linux = options.frozen.resolve(), options.linux.resolve()
    original, inputs, disk = prepare(output, stage, linux, options.probe.resolve(), read(options.placement))
    trials = []
    errors = {}
    for pair, sequence in enumerate(pipe.ORDER, 1):
        for system in sequence:
            if system in errors:
                continue
            try:
                trials.append(run_one(output, pair, system, original, inputs, disk, stage, linux))
            except (OSError, ValueError) as error:
                errors[system] = str(error)
                print(f"{system}: {error}", file=sys.stderr, flush=True)
    base.write_json(output / "status.json", {"completed": len(trials), "errors": errors})
    require(len(trials) == 6 and not errors, "incomplete; inspect status.json and raw logs")
    base.write_json(output / "summary.json", summarize(trials))


if __name__ == "__main__":
    main()
