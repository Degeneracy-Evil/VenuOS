#!/usr/bin/env python3
"""Read Linux switch accounting and Starry qperf deltas for capacity-controlled RV64 pipes."""
import argparse
import copy
import importlib.util
import json
from pathlib import Path
import re
import statistics
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = Path(subprocess.check_output(["git", "-C", HERE, "rev-parse", "--show-toplevel"], text=True).strip())
spec = importlib.util.spec_from_file_location("pipe_ref", ROOT / "venuos/results/pipe-rv64-20261202/run.py")
pipe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pipe)
base = pipe.base
read = pipe.read
check = pipe.require
CLASSES = {
    "idle": (65536, 4096, 4096), "single4k": (65536, 4096, 4096), "same4k_quiet": (65536, 4096, 4096),
    "same4k_cap16": (65536, 4096, 4096), "same4k_cap4": (16384, 4096, 4096), "same4k_cap1": (4096, 4096, 4096),
    "same32k": (65536, 32768, 32768), "same4k32k": (65536, 4096, 32768), "cross4k": (65536, 4096, 4096),
}
BURSTS = {"same4k_cap16", "same4k_cap4", "same4k_cap1", "same32k", "same4k32k"}
REGRESSION = ("test-pipe-poll-close", "bugfix-epoll-rearm", "syscall-test-epoll-exclusive")


def parse(log, system, guest=True):
    lines = log.read_text(errors="replace").splitlines()
    def single(pattern):
        matches = [match for line in lines if (match := re.fullmatch(pattern, line))]
        check(len(matches) == 1, pattern)
        return matches[0]
    cpu = single(rf"ATTR_META system={system} parent=(\d+) cross=(\d+) bytes=1048576 warm=131072")
    check(cpu[1] != cpu[2] and (not guest or cpu.groups() == ("0", "1")), "cpus")
    single("ATTR_DONE")
    if guest:
        single("BUILDSTORM_SCRIPT_EXIT=0")
        if system == "starry":
            for index in range(len(REGRESSION)):
                single(f"PIPE_ABI_{index}_OK")
    check(not any(line.startswith("ATTR_FAIL") for line in lines), "diagnostic failed")
    records = []
    for rep in (1, 2):
        order = list(CLASSES) if rep == 1 else reversed(CLASSES)
        for name in order:
            prefix = f"case={name} rep={rep}"
            def integers(tag):
                fields = single(rf"{tag} {prefix} ((?:\w+=\d+)(?: \w+=\d+)*)")[1].split()
                return {k: int(v) for k, v in (field.split("=") for field in fields)}
            payload = integers("ATTR_ROW")
            capacity, write_size, read_size = CLASSES[name]
            size = 0 if name == "idle" else 1048576
            check(payload["cap"] == capacity and payload["bytes"] == size, name)
            for kind, chunk in (("w", write_size), ("r", read_size)):
                check(payload[kind+"calls"] == size // chunk + payload[kind+"short"] + payload[kind+"intr"], name+" syscall accounting")
            record = {"case": name, "rep": rep, "payload": payload}
            if system == "starry":
                counters = integers("ATTR_QPERF")
                for direction, kind in (("read", "r"), ("write", "w")):
                    check(counters["pipe_"+direction+"_bytes"] == size and counters["pipe_"+direction+"_calls"] == payload[kind+"calls"], name+" global pipe counts contaminated")
                record["global_qperf"] = counters
            else:
                record["process_switches"] = integers("ATTR_LINUX")
            if name in BURSTS:
                runs = single(rf"ATTR_RUNS {prefix} ((?:[RW]\d+/\d+)(?: [RW]\d+/\d+)*)")[1].split()
                sequence = [(s[0], *map(int, s[1:].split("/"))) for s in runs]
                check(all(a[0] != b[0] for a, b in zip(sequence, sequence[1:])), "adjacent bursts")
                for who, short in (("W", "w"), ("R", "r")):
                    subset = [(calls, n) for side, calls, n in sequence if side == who]
                    check(sum(n for _, n in subset) == size and sum(c for c, _ in subset) == payload[short+"calls"]-payload[short+"intr"], "completion trace coverage")
                record["observed_user_actor_changes"] = len(sequence) - 1
                record["median_writer_burst_bytes"] = statistics.median(n for side, _, n in sequence if side == "W")
                record["completion_bursts"] = sequence
            records.append(record)
    return records


def build_image(official, output, utility):
    (output / "pipe-attr").symlink_to(utility)
    suite = ROOT / "test-suit/starryos/qemu/system"
    for name in REGRESSION:
        subprocess.run(["riscv64-linux-musl-gcc", "-O2", "-static", "-fno-pie", "-no-pie",
                        "-I", suite / "common", suite / name / "src/main.c", "-o", output / name], check=True)
    return pipe.install(official, output, ["pipe-attr", *REGRESSION])


def run_guest(system, output, disk, frozen, linux, placement, digest):
    dest = output / system
    dest.mkdir()
    (dest / "assets").symlink_to(frozen / "assets", target_is_directory=True)
    inherited = read(frozen / "manifest.json")
    manifest = copy.deepcopy(inherited)
    asset = manifest["assets"]["rv64"]
    manifest["assets"] = {"rv64": asset}
    pipe.base.verify_kernel_files(frozen / "assets/rv64", asset)
    asset.update(image=str(disk), image_sha256=digest)
    script = "/pipe-attr " + system
    if system == "linux":
        asset["kernel_sha256"] = {"Image": pipe.LINUX_SHA}
        asset.pop("symbol_archive_verified", None)
    else:
        script += "".join(f" && /{name} && echo PIPE_ABI_{i}_OK" for i, name in enumerate(REGRESSION))
    manifest.update(affinity_mode="qmp-vcpu", requested_node=placement["node"], kernel_kind=system,
                    official_workload=False, measurement="pipe scheduling attribution only", guest_command=script)
    base.write_json(dest / "manifest.json", manifest)
    cmd = pipe.command(system, asset, disk, frozen, linux)
    report = base.run_round(dest, manifest, "rv64", 1, 220, qemu_command=cmd)
    check(report["ok"] and report["script_exit"] == 0, f"guest failure {dest}")
    trial = dest / "rv64-1"
    affinity = read(trial / "affinity.json")
    check(all(affinity[k] == v for k, v in placement.items()), "affinity")
    log = trial / "console.log"
    return {"rounds": parse(log, system), "console_sha256": base.sha256(log), "kernel": asset["kernel_sha256"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-host", type=Path)
    parser.add_argument("--frozen", type=Path)
    parser.add_argument("--control", type=Path, help="selected clean RV64 Starry freeze")
    parser.add_argument("--linux", type=Path, help="Linux 6.12.116 RV64 Image")
    parser.add_argument("--placement", type=Path, help="this host's reference QMP affinity.json")
    parser.add_argument("--probe", type=Path, help="RV64 static probe binary")
    parser.add_argument("--output", type=Path, help="new output directory")
    args = parser.parse_args()
    if args.check_host:
        print(len(parse(args.check_host, "linux", guest=False)), "host case/repetitions passed")
        return
    if not all([args.frozen,args.control,args.linux,args.placement,args.probe,args.output]):
        parser.error("supply --frozen, --control, --linux, --placement, --probe and --output")
    reference = read(ROOT / "venuos/results/pipe-rv64-20261202/measured/results.json")["inputs"]
    reference["placement"] = {key: read(args.placement)[key] for key in pipe.PLACEMENT_KEYS}
    control = args.control.resolve()
    observed = read(args.frozen / "manifest.json")
    asset = observed["assets"]["rv64"]
    check(observed["commit"] == reference["starry_commit"] and asset["qemu_sha256"] == reference["qemu_sha256"] and asset["image_sha256"] == reference["original_disk_sha256"], "frozen identity")
    check(base.sha256(Path(asset["qemu"])) == reference["qemu_sha256"], "competition QEMU")
    linux = args.linux.resolve()
    check(base.sha256(linux) == pipe.LINUX_SHA, "expected Linux Image")
    output = args.output.resolve()
    output.mkdir(parents=True)
    disk = build_image(control, output, args.probe.resolve())
    digest = base.sha256(disk)
    print(output, flush=True)
    summary = {}
    errors = {}
    for system, stage in (("starry", args.frozen), ("linux", control)):
        try:
            summary[system] = run_guest(system, output, disk, stage, linux, reference["placement"], digest)
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            errors[system] = str(error)
    base.write_json(output / "status.json", {"completed": list(summary), "errors": errors})
    check(len(summary) == 2 and not errors, str(errors))
    summary.update(scope="Starry qperf counters are guest-global relaxed deltas; Linux getrusage is per participant. Same-core completion labels bound actual actor alternations, not scheduler transitions or kernel latency. Eventfd rendezvous can add a bounded control handoff. No diagnostic latency is used as native timing.",
                   disk_sha256=digest, probe_sha256=base.sha256(args.probe.resolve()), placement=reference["placement"])
    base.write_json(output / "results.json", summary)
    print("PIPE_ATTR_COMPLETE", flush=True)


if __name__ == "__main__":
    main()
