#!/usr/bin/env python3
"""Run the byte-identical successful RV64 policy probe on the RT control only."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = Path(subprocess.check_output(["git", "-C", HERE, "rev-parse", "--show-toplevel"], text=True).strip())
spec = importlib.util.spec_from_file_location("policystudy", ROOT / "venuos/results/pipe-wakeup-policy-rv64-20261202/run.py")
policy = importlib.util.module_from_spec(spec)
spec.loader.exec_module(policy)
base, pipe, read, check = policy.base, policy.pipe, policy.read, policy.check
PROBE = "6f12a015642eb373080fe513ff533376105445c4d00eaaf58bd15373be2407da"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, required=True, help="completed corrected three-system policy run (with its private.img)")
    parser.add_argument("--frozen", type=Path, required=True, help="selected RV64 Starry frozen input used by that run")
    parser.add_argument("--build", type=Path, required=True, help="directory created by build.sh containing build/ and linux-6.12.116/")
    parser.add_argument("--output", type=Path, required=True, help="new RT guest output directory")
    parser.add_argument("--check-only", action="store_true", help="check completed reference, probe and runtime feature declaration only")
    args = parser.parse_args()
    reference = args.reference.resolve()
    previous_result = read(reference / "results.json")
    disk = reference / "private.img"
    manifest = read(reference / "linux/manifest.json")
    asset = manifest["assets"]["rv64"]
    check(manifest["kernel_kind"] == "linux" and manifest["guest_command"] == "/pipe-policy linux", "expected original Linux command")
    check(asset["kernel_sha256"] == previous_result["linux"]["kernel"] == {"Image": pipe.LINUX_SHA}, "original NONE Linux")
    check(asset["image_sha256"] == previous_result["disk_sha256"] and asset["smp"] == 8 and asset["memory"] == "8G", "measurement disk/topology")
    binary = subprocess.check_output(["debugfs", "-R", "cat /pipe-policy", disk], stderr=subprocess.DEVNULL)
    check(hashlib.sha256(binary).hexdigest() == PROBE, "probe content differs from reference")
    check(all(kind in previous_result for kind in ("native", "starry", "linux")), "incomplete reference")
    # The RT and reference builds both use this release tree with independent O=.
    features = args.build / "linux-6.12.116/kernel/sched/features.h"
    table = features.read_text().splitlines()
    check(all(f"SCHED_FEAT({name}, false)" in table for name in ("HRTICK","HRTICK_DL")), "release scheduler feature defaults")
    if args.check_only:
        print("reference", reference.name, "installed probe", PROBE, "verified; no guest launched")
        return
    check(base.sha256(disk) == asset["image_sha256"] and base.sha256(Path(asset["qemu"])) == asset["qemu_sha256"], "changed measured disk/QEMU")
    image = args.build / "build/arch/riscv/boot/Image"
    digest = base.sha256(image)
    check(digest != pipe.LINUX_SHA, "distinct RT kernel required")
    base_result = read(HERE / "measured/results.json")
    check(digest == base_result["kernel_sha256"], "recreated RT Image differs from archived binary")
    config = read(HERE / "config-diff.json")
    check(config["expanded_rt_sha256"] == base.sha256(args.build / "build/.config"), "unaudited .config")
    selected = args.frozen.resolve()
    # Capture the kernel's own UTS version. DEBUG_FS is intentionally disabled in
    # both kernels; absence of a feature file is not used as the source of the value.
    command = ("/bin/busybox mount -t sysfs sysfs /sys && /bin/busybox uname -v "
               "&& if [ -r /sys/kernel/debug/sched/features ]; then /bin/busybox cat /sys/kernel/debug/sched/features; "
               "else echo RT_SCHED_FEATURE_FILE_UNEXPORTED; fi && /pipe-policy linux")
    asset.update(image=str(disk), kernel_sha256={"Image":digest})
    manifest.update(guest_command=command, measurement="RV64 Linux PREEMPT_RT policy attribution, separate from scores")
    output = args.output.resolve()
    output.mkdir(parents=True)
    (output / "assets").symlink_to(selected / "assets", target_is_directory=True)
    base.write_json(output / "manifest.json", manifest)
    qemu = pipe.command("linux", asset, disk, selected, image)
    report = base.run_round(output, manifest, "rv64", 1, 220, qemu_command=qemu)
    check(report["ok"] and report["script_exit"] == 0, f"guest failed: {output}")
    log = output / "rv64-1/console.log"
    raw = log.read_text(errors="replace").splitlines()
    check(any(line.startswith("Linux version 6.12.116 ") and "PREEMPT_RT" in line for line in raw), "PREEMPT_RT kernel boot banner")
    check(any(re.match(r"^#\d+ SMP PREEMPT_RT ", line) for line in raw), "PREEMPT_RT uname -v")
    check(raw.count("RT_SCHED_FEATURE_FILE_UNEXPORTED") == 1, "unexpected guest debugfs visibility")
    affinity = read(output / "rv64-1/affinity.json")
    old_affinity = read(reference / "linux/rv64-1/affinity.json")
    placement = {k: old_affinity[k] for k in pipe.PLACEMENT_KEYS}
    check(all(affinity[k] == v for k, v in placement.items()), "changed physical placement")
    corpus = policy.parse(log, "linux")
    summary = {"scope":"One RV64 Linux 6.12.116 PREEMPT_RT reference on the original policy measurement disk. No BuildStorm or CAgent scoring.",
               "kernel_sha256":digest, "config_sha256":config["expanded_rt_sha256"],
               "reference_kernel_sha256":pipe.LINUX_SHA, "reference_console_sha256":previous_result["linux"]["console_sha256"],
               "original_disk_sha256":previous_result["original_disk_sha256"], "measurement_disk_sha256":asset["image_sha256"],
               "qemu_sha256":asset["qemu_sha256"], "probe_sha256":PROBE,
               "sched_hrtick_compiled":True, "scheduler_features":{"HRTICK":False,"HRTICK_DL":False},
               "feature_evidence":"Linux release features.h defaults, sched.h compile-time constant when CONFIG_SCHED_DEBUG=n; no runtime feature file.",
               "placement":placement, "console_sha256":base.sha256(log), "rows":corpus}
    base.write_json(output / "results.json", summary)
    print(output)


if __name__ == "__main__":
    main()
