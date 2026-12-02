#!/usr/bin/env python3
"""Measure RV64 pipe lifecycle, stream I/O and process handoff on two frozen kernels."""
import argparse
import copy
import importlib
import json
import os
from pathlib import Path
import re
import shlex
import statistics
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = Path(subprocess.check_output(["git", "-C", HERE, "rev-parse", "--show-toplevel"], text=True).strip())
sys.path.insert(0, str(ROOT / "venuos/experiments/loopback-tcp"))
sys.path.insert(0, str(ROOT / "venuos/scripts"))
base = importlib.import_module("buildstorm-baseline")
cold = importlib.import_module("run-frozen-buildstorm")
install = importlib.import_module("guest").install
LINUX_SHA = "447002ee91fbb0bd6dfe1b374682782a48f5e7393123f27d69439b63e52114e4"
CONFIG = ROOT / "venuos/results/contest-integration-20261202.json"
CASES = {
    "empty": (256, 0), "first_byte": (256, 256),
    "ping_same": (256, 512), "ping_cross": (256, 512),
    "stream64k": (1, 65536), "stream1m": (1, 1048576),
}
ORDER = (("starry", "linux"), ("linux", "starry"), ("starry", "linux"))
PLACEMENT_KEYS = ("node", "vcpu_cpus", "emulator_cpus", "reserved_cpus")


def read(path):
    return json.loads(path.read_text())


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def parse(log, guest=True):
    lines = log.read_text(errors="replace").splitlines()

    def one(pattern):
        matches = [match for line in lines if (match := re.fullmatch(pattern, line))]
        require(len(matches) == 1, f"{log}: expected one {pattern}, got {len(matches)}")
        return matches[0]

    meta = one(r"PIPE_META parent=(\d+) cross=(\d+) chunk=4096")
    cpus = [int(x) for x in meta.groups()]
    require(cpus[0] != cpus[1] and (not guest or cpus == [0, 1]), "unexpected guest CPUs")
    atomic = one(r"PIPE_CONTRACT nonblock_atomic_eof capacity=(\d+) pipe_buf=4096")
    one(r"PIPE_CONTRACT two_atomic_writers")
    one(r"PIPE_CONTRACT fork_dup_exec_cloexec")
    one(r"PIPE_DONE")
    rows = {}
    require(sum(line.startswith("PIPE_ROW ") for line in lines) == len(CASES), "row count")
    for name, (count, volume) in CASES.items():
        sample = one(rf"PIPE_ROW name={name} operations={count} bytes={volume} ns=(\d+)")
        ns = int(sample[1])
        require(ns > 0, "duration must be positive")
        rows[name] = {"operations": count, "bytes": volume, "ns": ns, "ns_per_operation": ns / count}
        if name.startswith("stream"):
            rows[name]["MiB_per_s"] = volume * 1e9 / (ns * 1048576)
    return {"cpu": cpus, "capacity": int(atomic[1]), "pipe_buf": 4096,
            "contracts": ["nonblock_atomic_eof", "two_atomic_writers", "fork_dup_exec_cloexec"],
            "rows": rows}


def command(system, asset, disk, stage, linux):
    flags = [ROOT / "venuos/scripts/run-qemu.sh", "--arch", "rv64", "--kernel", system,
             "--smp", str(asset["smp"]), "--mem", asset["memory"], "--image", disk, "--dry-run"]
    if system == "linux":
        flags += ["--kernel-bin", linux, "--append",
                  "root=/dev/vda rootfstype=ext4 rootwait rw console=ttyS0,115200 earlycon=sbi init=/bin/sh"]
    else:
        flags += ["--kernel-bin", stage / "assets/rv64/starryos.bin",
                  "--initrd", stage / "assets/rv64/starryos.initramfs.cpio"]
    env = {**os.environ, "QEMU_BIN_DIR": str(Path(asset["qemu"]).parent)}
    args = shlex.split(subprocess.check_output(flags, env=env, text=True))
    require(args[0] == asset["qemu"] and any("snapshot=on" in arg for arg in args), "QEMU/disk wiring")
    return args


def run_one(output, system, pair, manifest, disk, placement, stage, linux):
    trial = output / f"pair-{pair}-{system}"
    trial.mkdir(exist_ok=True)
    for cached in sorted(trial.glob("attempt-*/verified.json")):
        return read(cached)
    attempt = trial / f"attempt-{len(list(trial.glob('attempt-*'))) + 1}"
    attempt.mkdir()
    (attempt / "assets").symlink_to(stage / "assets", target_is_directory=True)
    frozen = copy.deepcopy(manifest)
    asset = frozen["assets"]["rv64"]
    frozen["assets"] = {"rv64": asset}
    asset.update(image=str(disk), image_sha256=read(output / "inputs.json")["private_disk_sha256"])
    if system == "linux":
        asset["kernel_sha256"] = {"Image": LINUX_SHA}
        asset.pop("symbol_archive_verified", None)
    frozen.update(kernel_kind=system, measurement="RV64 pipe profile", official_workload=False,
                  affinity_mode="qmp-vcpu", requested_node=placement["node"], guest_command="/pipe-profile")
    base.write_json(attempt / "manifest.json", frozen)
    cmd = command(system, asset, disk, stage, linux)
    with disk.open("r+b") as stream, cold.residency_probe(stream) as probe:
        cold.cool_private_disk(stream, probe, attempt)
        result = base.run_round(attempt, frozen, "rv64", 1, 160, qemu_command=cmd)
    require(result["ok"] and result["script_exit"] == 0, f"{system} failed; see {attempt}/rv64-1/console.log")
    logs = attempt / "rv64-1"
    actual = read(logs / "affinity.json")
    require(all(actual[key] == placement[key] for key in PLACEMENT_KEYS), "affinity drift")
    data = parse(logs / "console.log")
    data.update(pair=pair, system=system, log=str(logs.relative_to(output) / "console.log"),
                console_sha256=base.sha256(logs / "console.log"))
    base.write_json(attempt / "verified.json", data)
    return data


def summarize(samples, official):
    medians = {}
    for name in CASES:
        durations = {}
        for system in ("starry", "linux"):
            durations[system] = [s["rows"][name]["ns_per_operation"] for s in samples if s["system"] == system]
        pairs = [a / b for a, b in zip(durations["starry"], durations["linux"])]
        medians[name] = {"median_ns_per_op": {k: statistics.median(v) for k, v in durations.items()},
                         "starry_over_linux_by_pair": pairs, "median_paired_ratio": statistics.median(pairs)}
    highest = max(s["rows"]["empty"]["ns_per_operation"] for s in samples if s["system"] == "starry")
    history = read(HERE / "history.json")
    count = history["buildstorm_12vcpu"]["venuos"]["pipe2"]
    seconds = count * highest / 1e9
    return {"samples": samples, "order": ORDER, "medians": medians,
            "illustrative_ceiling": {
                "assumption": "Apply the largest measured batch-average empty pipe2+both closes to every historical pipe2; pretend the whole lifecycle is serial and free after optimization. This is a scenario, not a rigorous wall-time bound.",
                "historical_pipe2": count, "highest_observed_empty_ns_per_operation": highest,
                "seconds": seconds, "relative_to_selected_official_wall_pct": 100 * seconds / official["buildstorm"]["elapsed_s"],
                "reference_official_elapsed_s": official["buildstorm"]["elapsed_s"]}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=HERE / "output", help="new or resumable measurement directory")
    parser.add_argument("--check-host-log", type=Path, help="validate a native smoke-test log without starting a VM")
    parser.add_argument("--frozen", type=Path, help="Starry freeze containing manifest.json and assets/rv64")
    parser.add_argument("--linux", type=Path, help="frozen Linux 6.12.116 RV64 Image")
    parser.add_argument("--placement", type=Path, help="reference QMP affinity.json on this host")
    parser.add_argument("--probe", type=Path, help="statically compiled RV64 probe")
    options = parser.parse_args()
    if options.check_host_log:
        print(json.dumps(parse(options.check_host_log, guest=False)))
        return
    if not all([options.frozen, options.linux, options.placement, options.probe]):
        parser.error("supply --frozen, --linux, --placement and --probe for a guest measurement")
    stage = options.frozen.resolve()
    linux = options.linux.resolve()
    probe_binary = options.probe.resolve()
    official = read(CONFIG)["architectures"]["rv64"]
    manifest = read(stage / "manifest.json")
    asset = manifest["assets"]["rv64"]
    require(asset["kernel_sha256"] == official["kernel_sha256"], "selected Starry ELF/bin/initramfs mismatch")
    base.verify_kernel_files(stage / "assets/rv64", asset)
    require(base.sha256(linux) == LINUX_SHA, "Linux Image hash")
    require(base.sha256(Path(asset["qemu"])) == asset["qemu_sha256"] == official["qemu_sha256"], "competition QEMU hash")
    require(asset["image_sha256"] == official["original_disk_sha256"] and asset["smp"] == 8 and asset["memory"] == "8G", "contest inputs")
    output = options.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    placement = read(options.placement)
    inputs = {"source_sha256": base.sha256(HERE / "probe.c"), "probe_sha256": base.sha256(probe_binary),
              "driver_sha256": base.sha256(HERE / "run.py"), "linux_version": "6.12.116", "linux_sha256": LINUX_SHA,
              "starry_commit": manifest["commit"], "starry_kernel": asset["kernel_sha256"],
              "qemu_sha256": asset["qemu_sha256"], "original_disk_sha256": asset["image_sha256"],
              "smp": 8, "memory": "8G", "placement": {k: placement[k] for k in PLACEMENT_KEYS}}
    inputs_file = output / "inputs.json"
    if inputs_file.exists():
        original = read(inputs_file)
        require(all(original[k] == v for k, v in inputs.items()), "changed inputs: choose another output directory")
        disk = output / original["private_disk"]
        require(base.sha256(disk) == original["private_disk_sha256"], "changed private disk")
    else:
        preparation = output / f"disk-{len(list(output.glob('disk-*'))) + 1}"
        preparation.mkdir()
        (preparation / "pipe-profile").symlink_to(probe_binary)
        disk = install(stage, preparation, ["pipe-profile"])
        inputs.update(private_disk=str(disk.relative_to(output)), private_disk_sha256=base.sha256(disk))
        base.write_json(inputs_file, inputs)
    samples = []
    errors = {}
    for pair, sequence in enumerate(ORDER, 1):
        for system in sequence:
            if system in errors:
                continue
            try:
                samples.append(run_one(output, system, pair, manifest, disk, placement, stage, linux))
            except (ValueError, OSError, subprocess.SubprocessError) as err:
                errors[system] = str(err)
                print(f"{system}: {err}", file=sys.stderr, flush=True)
    base.write_json(output / "status.json", {"samples": len(samples), "errors": errors})
    require(not errors and len(samples) == 6, "incomplete, inspect status.json and retained console logs")
    base.write_json(output / "summary.json", summarize(samples, official))


if __name__ == "__main__":
    main()
