#!/usr/bin/env python3
"""Freeze, compare, or count events on the RV64/LA64 12-vCPU timer experiment."""

import argparse
import copy
import importlib
import json
import os
from pathlib import Path
import shlex
import shutil
import statistics
import subprocess
import time

ROOT = Path(__file__).resolve().parents[2]
base = importlib.import_module("buildstorm-baseline")
cold = importlib.import_module("run-frozen-buildstorm")
base.TARGETS["rv64"] = (base.TARGETS["rv64"][0], 12, "riscv64")
LLVM = Path.home() / ".rustup/toolchains/nightly-2026-09-04-x86_64-unknown-linux-gnu/lib/rustlib/x86_64-unknown-linux-gnu/bin"
QEMU_SOURCE = Path.home() / "opt/src/qemu-10.0.2-la-patchJuly142025"
PROBE = ROOT / "venuos/probes/arch-events"
REFERENCE = ROOT / "venuos/results/buildstorm-linux-20261127.json"
CONFIG = ROOT / "venuos/configs/build-riscv64-qemu-mprotect-fresh-pte.toml"


def command(args, **kwargs):
    return subprocess.run(list(map(str, args)), check=True, cwd=ROOT, **kwargs)


def freeze(output):
    output.mkdir(parents=True)
    patch = subprocess.check_output(["git", "diff", "HEAD", "--", "*.rs"], cwd=ROOT)
    manifest = base.freeze(output, ["rv64"], True, 1)
    (output / "production.patch").write_bytes(patch)
    manifest.update(
        kernel_kind="starry",
        source_worktree={"dirty": True, "production_patch_sha256": base.sha256(output / "production.patch")},
        build_config={"path": str(CONFIG), "sha256": base.sha256(CONFIG)},
        measurement="timer-only candidate; HEAD plus recorded Rust patch; diagnostic 12-vCPU shape",
    )
    base.write_json(output / "manifest.json", manifest)


def build_probe(output, arch):
    output.mkdir(parents=True)
    flags = shlex.split(subprocess.check_output(["pkg-config", "--cflags", "--libs", "glib-2.0"], text=True))
    plugin = output / "arch-events.so"
    command(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-fPIC", "-shared",
             "-I" + str(QEMU_SOURCE / "include/qemu"), PROBE / "plugin.c", "-o", plugin, *flags])
    compiler = Path.home() / "opt" / f"{'riscv64' if arch == 'rv64' else 'loongarch64'}-linux-musl-cross/bin" / f"{'riscv64' if arch == 'rv64' else 'loongarch64'}-linux-musl-gcc"
    words = {}
    for kind, immediate in (("begin", "0x5a1"), ("end", "0x5a2")):
        binary = output / f"count-{kind}"
        command([compiler, "-nostdlib", "-static", "-no-pie", "-Wl,-Ttext=0x10000,-e,_start,--build-id=none",
                 "-DMARKER=" + immediate, PROBE / "marker.S", "-o", binary])
        text = output / f"{kind}.text"
        command([LLVM / "llvm-objcopy", "--dump-section", f".text={text}", binary, output / f"{kind}-copy.elf"])
        words[kind] = int.from_bytes(text.read_bytes()[:4], "little")
        header = subprocess.check_output(["readelf", "-h", str(binary)], text=True)
        if "0x10000" not in header:
            raise ValueError("marker entry address changed")
    return plugin, words


def symbols(elf):
    wanted = {
        "irq": "ax_hal::irq::handle_trap_irq",
        "timer": "ax_runtime::clock_event_runtime::timer_irq_handler",
        "ipi": "ax_runtime::ipi_delivery::irq_handler",
        "fault": "<starry_kernel::mm::aspace::lifecycle::MmPin>::handle_page_fault_result",
    }
    found = {}
    listing = subprocess.check_output([str(LLVM / "llvm-nm"), "-n", "-C", str(elf)], text=True)
    for row in listing.splitlines():
        fields = row.split(maxsplit=2)
        if len(fields) == 3:
            for key, name in wanted.items():
                if fields[2] == name:
                    if key in found:
                        raise ValueError("duplicate counter symbol")
                    found[key] = int(fields[0], 16)
    if set(found) != set(wanted):
        raise ValueError(f"missing event symbols: {set(wanted) - set(found)}")
    return found


def inject_probe(image, directory, arch, *, smoke=False):
    # The original image has a pending journal. Replay it on this diagnostic
    # copy before debugfs allocates inodes, or guest replay can undo injection.
    with (directory / "fsck.log").open("w") as log:
        checked = subprocess.run(["e2fsck", "-fy", str(image)], stdout=log, stderr=subprocess.STDOUT)
    if checked.returncode not in (0, 1, 2, 3):
        raise ValueError(f"diagnostic image repair failed: {checked.returncode}")
    plugin, words = build_probe(directory / "probe", arch)
    script = (ROOT / "venuos/upstream/buildstorm/buildstorm_testcode.sh").read_text()
    if smoke:
        script = """#!/bin/sh
set -eu
export HOME=/root RUSTUP_HOME=/root/.rustup CARGO_HOME=/root/.cargo
export RUSTUP_TOOLCHAIN=nightly-2026-05-28
echo BUILDSTORM_BEGIN mode=multi
echo VENUOS_VMSTAT_BEFORE
cat /proc/vmstat
/venuos-arch-begin
/root/.cargo/bin/rustc --version
sleep 1
/venuos-arch-end
echo VENUOS_VMSTAT_AFTER
cat /proc/vmstat
echo VENUOS_ARCH_SMOKE_OK
"""
    else:
        begin = 'T0=$(cut -d\' \' -f1 /proc/uptime 2>/dev/null)'
        end = 'T1=$(cut -d\' \' -f1 /proc/uptime 2>/dev/null)'
        if script.count(begin) != 1 or script.count(end) != 1:
            raise ValueError("official timing boundaries changed")
        script = script.replace(begin, "echo VENUOS_VMSTAT_BEFORE\ncat /proc/vmstat\n/venuos-arch-begin\n" + begin)
        script = script.replace(end, end + "\n/venuos-arch-end\necho VENUOS_VMSTAT_AFTER\ncat /proc/vmstat")
    guest = directory / "diagnostic.sh"
    guest.write_text(script)
    guest.chmod(0o755)
    commands = directory / "debugfs.commands"
    commands.write_text("\n".join([
        f"write {directory / 'probe/count-begin'} /venuos-arch-begin",
        f"write {directory / 'probe/count-end'} /venuos-arch-end",
        f"write {guest} /venuos-arch-diagnostic.sh", "",
    ]))
    with (directory / "debugfs.log").open("w") as log:
        command(["debugfs", "-w", "-f", commands, image], stdout=log, stderr=subprocess.STDOUT)
    # debugfs can return success on a failed command; verify the actual payloads.
    for local, remote in ((guest, "/venuos-arch-diagnostic.sh"),
                          (directory / "probe/count-begin", "/venuos-arch-begin"),
                          (directory / "probe/count-end", "/venuos-arch-end")):
        dumped = directory / (local.name + ".readback")
        command(["debugfs", "-R", f"dump {remote} {dumped}", image], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if dumped.read_bytes() != local.read_bytes():
            raise ValueError("diagnostic image injection failed")
    return plugin, words


def run_one(output, source, arch, *, count=False, smoke=False):
    output.mkdir(parents=True)
    manifest = copy.deepcopy(json.loads((source / "manifest.json").read_text()))
    manifest.update(affinity_mode="qmp-vcpu", requested_node=1, official_workload=not smoke,
                    guest_command="/bin/sh /glibc/buildstorm_testcode.sh", instrumented=False)
    asset = manifest["assets"][arch]
    asset["smp"] = 12
    base.verify_kernel_files(source / "assets" / arch, asset)
    for key in ("qemu", "image"):
        cold.check_hash(Path(asset[key]), asset[key + "_sha256"])
    image = output / "rootfs.img"
    command(["cp", "--reflink=auto", "--sparse=always", "--", asset["image"], image])
    cold.check_hash(image, asset["image_sha256"])
    asset["image"] = str(image)
    (output / "assets").symlink_to(source / "assets", target_is_directory=True)
    plugin_args = []
    if count:
        plugin, words = inject_probe(image, output, arch, smoke=smoke)
        asset["image_sha256"] = base.sha256(image)
        sites = symbols(source / "assets" / arch / "starryos")
        plugin_args = ["-plugin", ",".join([str(plugin), *[f"{k}={v:x}" for k, v in sites.items()],
                       *[f"{k}={v:x}" for k, v in words.items()], "out=" + str(output / "events.json")])]
        manifest.update(guest_command="/bin/sh /venuos-arch-diagnostic.sh", counter_sites=sites,
                        probe_sha256={str(p.relative_to(ROOT)): base.sha256(p) for p in PROBE.iterdir() if p.is_file()},
                        instrumented=True)
    frozen = source / "assets" / arch
    environment = os.environ.copy()
    if arch == "la64":
        shutil.copytree(frozen / "esp", output / "esp")
        shutil.copy2(frozen / "vars-template.fd", output / "vars.fd")
        environment.update(STARRY_ESP=str(output / "esp"), STARRY_VARS=str(output / "vars.fd"),
                           OVMF_CODE=str(frozen / "code.fd"))
    args = [ROOT / "venuos/scripts/run-qemu.sh", "--arch", arch, "--image", image,
            "--kernel-bin", frozen / "starryos.bin", "--smp", "12", "--mem", "8G", "--dry-run"]
    if arch == "rv64":
        args += ["--initrd", frozen / "starryos.initramfs.cpio"]
    qemu = shlex.split(subprocess.check_output(list(map(str, args)), env=environment, cwd=ROOT, text=True))
    qemu += plugin_args
    base.write_json(output / "manifest.json", manifest)
    with image.open("r+b") as stream, cold.residency_probe(stream) as residency:
        cold.cool_private_disk(stream, residency, output)
        result = base.run_round(output, manifest, arch, 1, 7200, qemu_command=qemu)
    base.verify_kernel_files(frozen, asset)
    cold.check_hash(image, asset["image_sha256"])
    cold.check_hash(Path(asset["qemu"]), asset["qemu_sha256"])
    affinity = json.loads((output / f"{arch}-1/affinity.json").read_text())
    placement = {key: affinity[key] for key in ("node", "vcpu_cpus", "emulator_cpus", "reserved_cpus", "memory_policy")}
    reference = json.loads(REFERENCE.read_text())
    expected = next(row["placement"] for row in reference["runs"] if row["arch"] == "la64")
    if placement != expected:
        raise ValueError("physical placement differs from LA64 reference")
    if count:
        events = json.loads((output / "events.json").read_text())
        if not events["started"] or not events["stopped"] or len(events["cpus"]) != 12:
            raise ValueError("incomplete event-count window")
        events["totals"] = {key: sum(cpu[key] for cpu in events["cpus"]) for key in events["cpus"][0] if key != "cpu"}
        totals = events["totals"]
        if totals["irq_total"] != sum(totals[k] for k in ("irq_timer", "irq_ipi", "irq_external", "irq_other")):
            raise ValueError("IRQ classifications do not reconcile")
        if totals["irq_other"] or not totals["fault_attempt"] or not totals["timer_handler"]:
            raise ValueError("invalid event coverage")
        console = (output / f"{arch}-1/console.log").read_text(errors="replace").replace("\r", "")
        snapshots = []
        for marker in ("VENUOS_VMSTAT_BEFORE\n", "VENUOS_VMSTAT_AFTER\n"):
            if console.count(marker) != 1:
                raise ValueError("missing or repeated VM snapshot")
            snapshot = console.split(marker)[1].split("pgfault ", 1)[1].splitlines()[0]
            snapshots.append(int(snapshot))
        events["pgfault_snapshots"] = snapshots
        events["pgfault_delta"] = snapshots[1] - snapshots[0]
        base.write_json(output / "events.json", events)
        if smoke:
            if "VENUOS_ARCH_SMOKE_OK" not in console or result["script_exit"] != 0:
                raise ValueError("event smoke workload failed")
        elif not result["ok"]:
            raise ValueError("instrumented official workload failed")
    elif not result["ok"]:
        raise ValueError("official workload failed")
    return {"result": result, "placement": placement, "directory": str(output)}


def batch(args):
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=args.resume)
    plan_path = output / "plan.json"
    if args.resume:
        plan = json.loads(plan_path.read_text())
        if plan["driver_sha256"] != base.sha256(Path(__file__)):
            raise ValueError("driver changed since this batch was planned")
    else:
        variants = {"control": str(args.control.resolve()), "candidate": str(args.candidate.resolve())}
        schedule = [{"variant": variant, "round": number} for number in range(1, 4)
                    for variant in (("control", "candidate") if number % 2 else ("candidate", "control"))]
        plan = {"variants": variants, "schedule": schedule, "arch": "rv64", "started": time.time(),
                "driver_sha256": base.sha256(Path(__file__)), "instrumented": False}
        base.write_json(plan_path, plan)
    completed_path = output / "completed.json"
    rows = json.loads(completed_path.read_text()) if completed_path.exists() else []
    for item in plan["schedule"][len(rows):]:
        label = "{variant}-{round}".format(**item)
        base.write_json(output / "status.json", {"state": "running", "run": label, "completed": len(rows), "pid": os.getpid()})
        print(time.ctime(), "starting", label, flush=True)
        row = run_one(output / label, Path(plan["variants"][item["variant"]]), plan["arch"])
        rows.append({**item, **row})
        base.write_json(completed_path, rows)
        print(time.ctime(), "finished", label, row["result"], flush=True)
    samples = {variant: [row["result"]["elapsed_s"] for row in rows if row["variant"] == variant] for variant in plan["variants"]}
    medians = {key: statistics.median(values) for key, values in samples.items()}
    base.write_json(output / "comparison.json", {"samples_s": samples, "medians_s": medians,
                    "time_reduction_percent": 100 * (1 - medians["candidate"] / medians["control"]),
                    "speedup": medians["control"] / medians["candidate"]})
    base.write_json(output / "status.json", {"state": "complete", "completed": len(rows)})


def count_batch(args):
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=args.resume)
    plan_path = output / "plan.json"
    if args.resume:
        plan = json.loads(plan_path.read_text())
        if plan["driver_sha256"] != base.sha256(Path(__file__)):
            raise ValueError("driver changed since this count batch was planned")
    else:
        plan = {"inputs": {"rv64": str(args.candidate.resolve()), "la64": str(args.control.resolve())},
                "schedule": [{"arch": arch, "round": number} for number in range(1, 4)
                             for arch in (("rv64", "la64") if number % 2 else ("la64", "rv64"))],
                "driver_sha256": base.sha256(Path(__file__)), "instrumented": True}
        base.write_json(plan_path, plan)
    completed_path = output / "completed.json"
    rows = json.loads(completed_path.read_text()) if completed_path.exists() else []
    for item in plan["schedule"][len(rows):]:
        label = "{arch}-{round}".format(**item)
        base.write_json(output / "status.json", {"state": "running", "run": label, "completed": len(rows), "pid": os.getpid()})
        print(time.ctime(), "starting", label, flush=True)
        directory = output / label
        row = run_one(directory, Path(plan["inputs"][item["arch"]]), item["arch"], count=True)
        row["events"] = json.loads((directory / "events.json").read_text())
        rows.append({**item, **row})
        base.write_json(completed_path, rows)
        print(time.ctime(), "finished", label, row["events"]["totals"], flush=True)
    base.write_json(output / "status.json", {"state": "complete", "completed": len(rows)})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("freeze", "batch", "counts", "count", "smoke"))
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--control", type=Path)
    parser.add_argument("--candidate", type=Path)
    parser.add_argument("--arch", choices=("rv64", "la64"), default="rv64")
    parser.add_argument("--resume", action="store_true")
    args = parser.parse_args()
    if args.mode == "freeze":
        freeze(args.output.resolve())
    elif args.mode in ("batch", "counts"):
        if not args.control or not args.candidate:
            parser.error("batch requires both frozen inputs")
        (batch if args.mode == "batch" else count_batch)(args)
    else:
        if not args.candidate:
            parser.error("count/smoke requires one frozen input")
        print(json.dumps(run_one(args.output.resolve(), args.candidate.resolve(), args.arch,
                                count=True, smoke=args.mode == "smoke")))


if __name__ == "__main__":
    main()
