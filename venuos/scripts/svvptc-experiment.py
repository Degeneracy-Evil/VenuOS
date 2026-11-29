#!/usr/bin/env python3
"""Measure Svvptc off/on with one frozen RV64 kernel and the official disk."""

import argparse
import copy
import datetime
import importlib
import json
import os
from pathlib import Path
import platform
import shlex
import statistics
import subprocess

base = importlib.import_module("buildstorm-baseline")
cold = importlib.import_module("run-frozen-buildstorm")
ROOT = Path(__file__).resolve().parents[2]
base.TARGETS = {"rv64": (base.TARGETS["rv64"][0], 12, "riscv64")}


def stamp():
    return datetime.datetime.now().astimezone().isoformat()


def run_one(output, source, mode, expected_placement):
    output.mkdir()
    manifest = copy.deepcopy(json.loads((source / "manifest.json").read_text()))
    asset = manifest["assets"]["rv64"]
    frozen = source / "assets/rv64"
    base.verify_kernel_files(frozen, asset)
    for key in ("qemu", "image"):
        cold.check_hash(Path(asset[key]), asset[key + "_sha256"])
    image = output / "rootfs.img"
    subprocess.run(["cp", "--reflink=auto", "--sparse=always", "--", asset["image"], str(image)], check=True)
    cold.check_hash(image, asset["image_sha256"])
    asset.update(image=str(image), smp=12, memory="8G")
    (output / "assets").symlink_to(source / "assets", target_is_directory=True)
    manifest.update(
        affinity_mode="qmp-vcpu", requested_node=1, official_workload=True,
        guest_command="/bin/sh /glibc/buildstorm_testcode.sh", instrumented=False,
        measurement="svvptc-only; diagnostic 12 vCPUs, 8 GiB; original official disk",
        svvptc=mode, frozen_input=str(source),
        frozen_manifest_sha256=base.sha256(source / "manifest.json"),
    )
    args = [str(ROOT / "venuos/scripts/run-qemu.sh"), "--arch", "rv64",
            "--image", str(image), "--kernel-bin", str(frozen / "starryos.bin"),
            "--initrd", str(frozen / "starryos.initramfs.cpio"),
            "--smp", "12", "--mem", "8G", "--dry-run"]
    command = shlex.split(subprocess.check_output(args, cwd=ROOT, text=True))
    index = command.index("-cpu") + 1
    assert command[index] == "rv64"
    command[index] += ",svvptc=" + mode
    base.write_json(output / "manifest.json", manifest)
    with image.open("r+b") as stream, cold.residency_probe(stream) as probe:
        cold.cool_private_disk(stream, probe, output)
        result = base.run_round(output, manifest, "rv64", 1, 7200, qemu_command=command)
    base.verify_kernel_files(frozen, asset)
    cold.check_hash(image, asset["image_sha256"])
    cold.check_hash(Path(asset["qemu"]), asset["qemu_sha256"])
    affinity = json.loads((output / "rv64-1/affinity.json").read_text())
    placement = {key: affinity[key] for key in expected_placement}
    if placement != expected_placement:
        raise RuntimeError("physical placement differs from the twelve-core reference")
    console = (output / "rv64-1/console.log").read_text(errors="replace").replace("\r", "")
    expected = "enabled" if mode == "on" else "disabled"
    line = "RISC-V Svvptc new-PTE visibility: " + expected
    if not result["ok"] or console.count(line + "\n") != 1:
        raise RuntimeError("official workload or firmware capability selection failed")
    return dict(mode=mode, result=result, placement=placement, directory=str(output), finished=stamp())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--reference", type=Path, required=True,
                        help="previous comparison JSON containing runs and physical placement")
    parser.add_argument("--resume", action="store_true")
    args = parser.parse_args()
    output, source = args.output.resolve(), args.source.resolve()
    output.mkdir(parents=True, exist_ok=args.resume)
    plan_path = output / "plan.json"
    if args.resume:
        plan = json.loads(plan_path.read_text())
        if (plan["driver_sha256"] != base.sha256(Path(__file__))
                or plan["source"] != str(source)
                or plan["manifest_sha256"] != base.sha256(source / "manifest.json")):
            raise ValueError("driver or frozen input changed since planning")
    else:
        reference = json.loads(args.reference.read_text())
        placement = next(row["placement"] for row in reference["runs"] if row["arch"] == "la64")
        plan = dict(
            source=str(source), manifest_sha256=base.sha256(source / "manifest.json"),
            schedule=[dict(mode=mode, round=number) for number in range(1, 4)
                      for mode in (("off", "on") if number % 2 else ("on", "off"))],
            expected_placement=placement, started=stamp(), driver_sha256=base.sha256(Path(__file__)),
            reference=dict(path=str(args.reference.resolve()), sha256=base.sha256(args.reference)),
            host=dict(uname=platform.uname()._asdict(), allowed_cpus=sorted(os.sched_getaffinity(0))),
            dependencies={name: base.sha256(ROOT / "venuos/scripts" / name) for name in
                          ("buildstorm-baseline.py", "run-frozen-buildstorm.py", "qemu_pinning.py", "run-qemu.sh")},
        )
        base.write_json(plan_path, plan)
    completed = output / "completed.json"
    rows = json.loads(completed.read_text()) if completed.exists() else []
    try:
        for item in plan["schedule"][len(rows):]:
            label = "{mode}-{round}".format(**item)
            base.write_json(output / "status.json", dict(state="running", run=label, completed=len(rows), pid=os.getpid(), updated=stamp()))
            print(stamp(), "starting", label, flush=True)
            row = run_one(output / label, source, item["mode"], plan["expected_placement"])
            rows.append(dict(round=item["round"], **row))
            base.write_json(completed, rows)
            print(stamp(), "finished", label, row["result"], flush=True)
        samples = {mode: [row["result"]["elapsed_s"] for row in rows if row["mode"] == mode] for mode in ("off", "on")}
        assert all(len(values) == 3 for values in samples.values())
        medians = {key: statistics.median(values) for key, values in samples.items()}
        base.write_json(output / "comparison.json", dict(samples_s=samples, medians_s=medians,
            time_reduction_percent=100 * (1 - medians["on"] / medians["off"]), speedup=medians["off"] / medians["on"]))
        base.write_json(output / "status.json", dict(state="complete", completed=len(rows), finished=stamp()))
    except BaseException as error:
        base.write_json(output / "status.json", dict(state="failed", completed=len(rows), error=repr(error), updated=stamp()))
        raise


if __name__ == "__main__":
    main()
