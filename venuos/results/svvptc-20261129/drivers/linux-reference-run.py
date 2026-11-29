#!/usr/bin/env python3
"""Run six serial RV64 12-vCPU diagnostic Linux/Venuos measurements."""

import argparse
import copy
import datetime
import importlib
import json
import os
from pathlib import Path
import platform
import shutil
import shlex
import statistics
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[3]
OUT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT / "venuos/scripts"))
base = importlib.import_module("buildstorm-baseline")
cold = importlib.import_module("run-frozen-buildstorm")
# Isolated diagnostic expectation; the shared official RV64 default stays 8.
base.TARGETS = {"rv64": (base.TARGETS["rv64"][0], 12, "riscv64")}
REFERENCE = ROOT / "venuos/results/buildstorm-linux-20261127.json"


def stamp():
    return datetime.datetime.now().astimezone().isoformat()


def prepare():
    inputs = {}
    reference = json.loads(REFERENCE.read_text())
    for arch in ("rv64",):
        source = ROOT / f"venuos/logs/mossos-20261123/frozen92-original-{arch}"
        saved = json.loads((source / "manifest.json").read_text())
        asset = saved["assets"][arch]
        base.verify_kernel_files(source / "assets" / arch, asset)
        cold.check_hash(Path(asset["qemu"]), asset["qemu_sha256"])
        cold.check_hash(Path(asset["image"]), asset["image_sha256"])
        assert asset == reference["inputs"][arch]["venuos"]["manifest"]["assets"][arch]
        saved = copy.deepcopy(saved)
        asset = saved["assets"][arch]
        asset["smp"] = 12
        inputs[arch] = {"venuos": {"directory": str(source), "manifest": saved}}
        directory = OUT / "inputs" / f"linux-{arch}"
        frozen = directory / "assets" / arch
        frozen.mkdir(parents=True)
        previous_linux = reference["inputs"][arch]["linux"]
        previous_assets = Path(previous_linux["directory"]) / "assets" / arch
        previous_asset = previous_linux["manifest"]["assets"][arch]
        base.verify_kernel_files(previous_assets, previous_asset)
        for name in ("linux.kernel", "linux.config"):
            shutil.copy2(previous_assets / name, frozen / name)
        linux_asset = {key: value for key, value in asset.items()
                       if key not in ("kernel_sha256", "symbol_archive_verified")}
        linux_asset["kernel_sha256"] = {p.name: base.sha256(p) for p in frozen.iterdir()}
        manifest = {"kernel_kind": "linux", "linux_version": "6.12.116",
                    "assets": {arch: linux_asset}, "frozen_at": stamp(),
                    "original_linux_input": previous_linux["directory"]}
        assert linux_asset["kernel_sha256"] == previous_asset["kernel_sha256"]
        base.write_json(directory / "manifest.json", manifest)
        inputs[arch]["linux"] = {"directory": str(directory), "manifest": manifest}
    schedule = []
    for number in range(1, 4):
        for arch in ("rv64",):
            variants = ("linux", "venuos") if (number + (arch == "rv64")) % 2 else ("venuos", "linux")
            schedule.extend({"arch": arch, "variant": variant, "round": number} for variant in variants)
    la_reference = next(r for r in reference["runs"] if r["arch"] == "la64")
    plan = {"started": stamp(), "head": subprocess.check_output(
                ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
            "production_commit": "b03b67f1b25c04e35dddbe0e885f4035bfaa9c26",
            "source_equivalence": "HEAD differs in production Rust only by six test-function assertions",
            "source_diff": subprocess.check_output(["git", "diff", "b03b67f", "HEAD", "--", "*.rs"],
                                                    cwd=ROOT, text=True),
            "host": {"uname": platform.uname()._asdict(), "cpuinfo": Path("/proc/cpuinfo").read_text(),
                     "allowed_cpus": sorted(os.sched_getaffinity(0))},
            "node": 1, "schedule": schedule, "inputs": inputs,
            "measurement_shape": "diagnostic RV64 12 vCPUs, 8 GiB; official RV64 remains 8 vCPUs",
            "reference": {"file": str(REFERENCE), "sha256": base.sha256(REFERENCE),
                          "summary": reference["summary"]},
            "expected_placement": la_reference["placement"],
            "method": "serial interleaved; unchanged frozen kernels and official original disk; fresh snapshot; zero host page residency; 12 QMP-pinned vCPUs on the preceding LA64 CPU placement; default host NUMA memory policy; no profiling",
            "driver_sha256": base.sha256(Path(__file__)),
            "runner_sha256": {name: base.sha256(ROOT / "venuos/scripts" / name) for name in
                              ("buildstorm-baseline.py", "run-frozen-buildstorm.py", "qemu_pinning.py", "run-qemu.sh")}}
    base.write_json(OUT / "plan.json", plan)
    return plan


def run_one(plan, item):
    arch, variant, number = item["arch"], item["variant"], item["round"]
    source = Path(plan["inputs"][arch][variant]["directory"])
    saved = plan["inputs"][arch][variant]["manifest"]
    directory = OUT / f"{arch}-{variant}-{number}"
    directory.mkdir()
    asset = copy.deepcopy(saved["assets"][arch])
    base.verify_kernel_files(source / "assets" / arch, asset)
    for key in ("qemu", "image"):
        cold.check_hash(Path(asset[key]), asset[key + "_sha256"])
    image = directory / "rootfs.img"
    subprocess.run(["cp", "--reflink=auto", "--sparse=always", "--", asset["image"], str(image)], check=True)
    cold.check_hash(image, asset["image_sha256"])
    asset["image"] = str(image)
    manifest = {"kernel_kind": saved["kernel_kind"], "assets": {arch: asset}, "started": stamp(),
                "affinity_mode": "qmp-vcpu", "requested_node": plan["node"],
                "measurement": "serial-same-core-rv64-12vcpu-diagnostic",
                "guest_command": "/bin/sh /glibc/buildstorm_testcode.sh", "official_workload": True,
                "frozen_input": {"directory": str(source), "manifest_sha256": base.sha256(source / "manifest.json")}}
    for key in ("commit", "build_config", "build_environment", "source_worktree", "linux_version"):
        if key in saved:
            manifest[key] = saved[key]
    (directory / "assets").symlink_to(source / "assets", target_is_directory=True)
    base.write_json(directory / "manifest.json", manifest)
    command = [str(ROOT / "venuos/scripts/run-qemu.sh"), "--arch", arch,
               "--image", str(image), "--smp", "12", "--mem", "8G", "--dry-run"]
    if variant == "linux":
        command += ["--kernel", "linux",
                   "--kernel-bin", str(source / "assets" / arch / "linux.kernel"), "--image", str(image),
                   "--append", "root=/dev/vda rw console=ttyS0,115200 earlycon init=/bin/sh"]
    else:
        command += ["--kernel", "starry", "--kernel-bin", str(source / "assets" / arch / "starryos.bin"),
                    "--initrd", str(source / "assets" / arch / "starryos.initramfs.cpio")]
    command = shlex.split(subprocess.check_output(command, cwd=ROOT, text=True))
    assert command[command.index("-smp") + 1] == "12"
    with image.open("r+b") as stream, cold.residency_probe(stream) as probe:
        cold.cool_private_disk(stream, probe, directory)
        result = base.run_round(directory, manifest, arch, 1, 7200, qemu_command=command)
    base.verify_kernel_files(source / "assets" / arch, asset)
    for path, expected in ((image, asset["image_sha256"]), (Path(asset["qemu"]), asset["qemu_sha256"])):
        cold.check_hash(path, expected)
    affinity = json.loads((directory / f"{arch}-1/affinity.json").read_text())
    placement = {key: affinity[key] for key in ("node", "vcpu_cpus", "emulator_cpus", "reserved_cpus", "memory_policy")}
    if placement != plan["expected_placement"]:
        raise RuntimeError("12-vCPU placement differs from the preceding LA64 measurement")
    return {**item, "directory": str(directory), "result": result, "placement": placement, "finished": stamp()}


def summarize(rows):
    result = {}
    for arch in ("rv64",):
        stats = {}
        for variant in ("venuos", "linux"):
            values = [row["result"]["elapsed_s"] for row in rows if row["arch"] == arch and row["variant"] == variant]
            if len(values) != 3:
                raise ValueError("three complete samples required")
            stats[variant] = {"samples_s": values, "median_s": statistics.median(values),
                              "min_s": min(values), "max_s": max(values)}
        venuos, linux = (stats[name]["median_s"] for name in ("venuos", "linux"))
        result[arch] = {"variants": stats, "venuos_over_linux": venuos / linux,
                        "extra_time_s": venuos - linux, "extra_time_percent": 100 * (venuos / linux - 1),
                        "venuos_time_reduction_to_match_linux_percent": 100 * (1 - linux / venuos)}
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--resume", action="store_true")
    args = parser.parse_args()
    plan = json.loads((OUT / "plan.json").read_text()) if args.resume else prepare()
    completed_path = OUT / "completed.json"
    rows = json.loads(completed_path.read_text()) if completed_path.exists() else []
    try:
        for item in plan["schedule"][len(rows):]:
            label = "{arch}-{variant}-{round}".format(**item)
            base.write_json(OUT / "status.json", {"state": "running", "run": label, "completed": len(rows),
                                                  "total": 6, "pid": os.getpid(), "updated": stamp()})
            print(stamp(), "starting", label, flush=True)
            row = run_one(plan, item)
            rows.append(row)
            base.write_json(completed_path, rows)
            print(stamp(), "finished", label, json.dumps(row["result"]), flush=True)
            if not row["result"]["ok"]:
                raise RuntimeError(f"official workload failed: {label}")
            prior = [r for r in rows[:-1] if r["arch"] == item["arch"]]
            if any(r["placement"] != row["placement"] for r in prior):
                raise RuntimeError("physical placement changed")
        base.write_json(OUT / "comparison.json", summarize(rows))
        base.write_json(OUT / "status.json", {"state": "complete", "completed": len(rows), "finished": stamp()})
    except BaseException as error:
        base.write_json(OUT / "status.json", {"state": "failed", "completed": len(rows), "error": repr(error), "updated": stamp()})
        raise


if __name__ == "__main__":
    main()
