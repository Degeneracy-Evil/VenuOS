#!/usr/bin/env python3
"""Compare full and page-directed SFENCE in one diagnostic QEMU binary."""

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


def run_one(plan, item, output):
    directory = output / "{system}-{mode}-{round}".format(**item)
    directory.mkdir()
    source = Path(plan["sources"][item["system"]]["directory"])
    saved = json.loads((source / "manifest.json").read_text())
    frozen = source / "assets/rv64"
    asset = copy.deepcopy(saved["assets"]["rv64"])
    base.verify_kernel_files(frozen, asset)
    cold.check_hash(source / "manifest.json", plan["sources"][item["system"]]["manifest_sha256"])
    cold.check_hash(Path(plan["qemu"]), plan["qemu_sha256"])
    cold.check_hash(Path(plan["firmware"]), plan["firmware_sha256"])
    image = directory / "rootfs.img"
    subprocess.run(["cp", "--reflink=auto", "--sparse=always", "--", asset["image"], str(image)], check=True)
    cold.check_hash(image, asset["image_sha256"])
    asset.update(image=str(image), smp=12, memory="8G", qemu=plan["qemu"],
                 qemu_sha256=plan["qemu_sha256"], qemu_version=plan["qemu_version"])
    (directory / "assets").symlink_to(source / "assets", target_is_directory=True)
    manifest = dict(kernel_kind=saved["kernel_kind"], assets={"rv64": asset},
                    affinity_mode="qmp-vcpu", requested_node=1,
                    official_workload=True, guest_command="/bin/sh /glibc/buildstorm_testcode.sh",
                    instrumented=False, diagnostic_emulator=True, sfence_page=item["mode"],
                    measurement="diagnostic QEMU SFENCE model; not an official score",
                    frozen_input=str(source), source_manifest_sha256=base.sha256(source / "manifest.json"),
                    firmware=plan["firmware"], firmware_sha256=plan["firmware_sha256"])
    for key in ("commit", "build_config", "source_worktree", "linux_version"):
        if key in saved:
            manifest[key] = saved[key]
    base.write_json(directory / "manifest.json", manifest)
    args = [str(ROOT / "venuos/scripts/run-qemu.sh"), "--arch", "rv64", "--image", str(image),
            "--smp", "12", "--mem", "8G", "--dry-run"]
    if item["system"] == "linux":
        args += ["--kernel", "linux", "--kernel-bin", str(frozen / "linux.kernel"),
                 "--append", "root=/dev/vda rw console=ttyS0,115200 earlycon init=/bin/sh"]
    else:
        args += ["--kernel", "starry", "--kernel-bin", str(frozen / "starryos.bin"),
                 "--initrd", str(frozen / "starryos.initramfs.cpio")]
    command = shlex.split(subprocess.check_output(args, cwd=ROOT, text=True))
    command[0] = plan["qemu"]
    cpu = command.index("-cpu") + 1
    assert command[cpu] == "rv64"
    command[cpu] = "rv64,svvptc=on,x-sfence-page=" + item["mode"]
    command += ["-L", plan["firmware_directory"]]
    assert "-plugin" not in command and "-gdb" not in command
    with image.open("r+b") as stream, cold.residency_probe(stream) as probe:
        cold.cool_private_disk(stream, probe, directory)
        result = base.run_round(directory, manifest, "rv64", 1, 7200, qemu_command=command)
    base.verify_kernel_files(frozen, asset)
    for path, digest in ((image, asset["image_sha256"]), (Path(plan["qemu"]), plan["qemu_sha256"]),
                         (Path(plan["firmware"]), plan["firmware_sha256"])):
        cold.check_hash(path, digest)
    affinity = json.loads((directory / "rv64-1/affinity.json").read_text())
    placement = {key: affinity[key] for key in plan["expected_placement"]}
    assert placement == plan["expected_placement"], "physical placement changed"
    if item["system"] == "venuos":
        text = (directory / "rv64-1/console.log").read_text(errors="replace").replace("\r", "")
        assert text.count("RISC-V Svvptc new-PTE visibility: enabled\n") == 1
    return dict(**item, directory=str(directory), result=result, placement=placement, finished=stamp())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--venuos-source", type=Path, required=True)
    parser.add_argument("--linux-source", type=Path, required=True)
    parser.add_argument("--qemu", type=Path, required=True)
    parser.add_argument("--firmware-directory", type=Path, required=True)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir()
    reference = json.loads(args.reference.read_text())
    placement = next(row["placement"] for row in reference["runs"] if row["arch"] == "la64")
    qemu = args.qemu.resolve()
    firmware_directory = args.firmware_directory.resolve()
    firmware = firmware_directory / "opensbi-riscv64-generic-fw_dynamic.bin"
    sources = {name: dict(directory=str(path.resolve()), manifest_sha256=base.sha256(path / "manifest.json"))
               for name, path in (("venuos", args.venuos_source), ("linux", args.linux_source))}
    plan = dict(started=stamp(), driver_sha256=base.sha256(Path(__file__)), sources=sources,
                qemu=str(qemu), qemu_sha256=base.sha256(qemu),
                qemu_version=subprocess.check_output([str(qemu), "--version"], text=True).splitlines()[0],
                firmware_directory=str(firmware_directory), firmware=str(firmware), firmware_sha256=base.sha256(firmware),
                expected_placement=placement, reference_sha256=base.sha256(args.reference),
                host=dict(uname=platform.uname()._asdict(), allowed_cpus=sorted(os.sched_getaffinity(0))),
                schedule=[dict(system=system, mode=mode, round=1) for system, mode in
                          (("venuos", "off"), ("venuos", "on"), ("linux", "on"), ("linux", "off"))],
                dependencies={name: base.sha256(ROOT / "venuos/scripts" / name) for name in ("buildstorm-baseline.py", "run-frozen-buildstorm.py", "qemu_pinning.py", "run-qemu.sh")},
                scope="One pair per system, screening only; same diagnostic emulator, fixed kernels, Svvptc on throughout, official original disk, no probes.")
    base.write_json(output / "plan.json", plan)
    rows = []
    try:
        for item in plan["schedule"]:
            base.write_json(output / "status.json", dict(state="running", run=item, completed=len(rows), pid=os.getpid(), updated=stamp()))
            print(stamp(), "starting", item, flush=True)
            row = run_one(plan, item, output)
            rows.append(row)
            base.write_json(output / "completed.json", rows)
            print(stamp(), "finished", row["result"], flush=True)
            if not row["result"]["ok"]:
                raise RuntimeError("official workload failed; preserve failure and stop")
        summary = {}
        for system in ("venuos", "linux"):
            times = {mode: [r["result"]["elapsed_s"] for r in rows if r["system"] == system and r["mode"] == mode]
                     for mode in ("off", "on")}
            values = {mode: statistics.median(samples) for mode, samples in times.items()}
            summary[system] = dict(samples_s=times, time_reduction_s=values["off"] - values["on"],
                                   time_reduction_percent=100 * (1 - values["on"] / values["off"]))
        base.write_json(output / "comparison.json", summary)
        base.write_json(output / "status.json", dict(state="complete", completed=len(rows), finished=stamp()))
    except BaseException as error:
        base.write_json(output / "status.json", dict(state="failed", completed=len(rows), error=repr(error), updated=stamp()))
        raise


if __name__ == "__main__":
    main()
