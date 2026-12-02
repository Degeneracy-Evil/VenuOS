#!/usr/bin/env python3
"""Counterfactual on normal-vs-batch participants using three previously frozen RV64 kernels/boots."""
import argparse
import copy
import importlib.util
import json
from pathlib import Path
import re
import statistics
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = Path(subprocess.check_output(["git","-C",HERE,"rev-parse","--show-toplevel"],text=True).strip())
spec = importlib.util.spec_from_file_location("pipe_attribution", ROOT / "venuos/results/pipe-switches-rv64-20261202/run.py")
old = importlib.util.module_from_spec(spec)
spec.loader.exec_module(old)
base, pipe, read, check = old.base, old.pipe, old.read, old.check
SIZE = 1048576


def cases():
    yield "idle", 0, 0
    yield "single", 0, 0
    for reader in ("other", "batch"):
        for writer in ("other", "batch"):
            for label in ("quiet", "runs"):
                yield f"{reader}_{writer}_{label}", 3 if reader == "batch" else 0, 3 if writer == "batch" else 0
    yield "other_other_onepage", 0, 0


def parse(log, system, guest=True):
    lines = log.read_text(errors="replace").splitlines()
    def one(pattern):
        hits = [match for line in lines if (match := re.fullmatch(pattern, line))]
        check(len(hits) == 1, f"{log}: {pattern}")
        return hits[0]
    cpus = one(rf"ATTR_META system={system} parent=(\d+) cross=(\d+) bytes={SIZE} warm=131072").groups()
    check(cpus[0] != cpus[1] and (not guest or cpus == ("0", "1")), "guest CPU")
    one("ATTR_DONE")
    if guest:
        one("BUILDSTORM_SCRIPT_EXIT=0")
    check(not any(line.startswith("ATTR_FAIL") for line in lines), "failed guest contract")
    output = {}
    for name, reader, writer in cases():
        samples = []
        for rep in range(1, 5):
            key = f"case={name} rep={rep}"
            def counters(tag):
                fields = one(rf"{tag} {key} (\w+=\d+(?: \w+=\d+)*)")[1]
                return {k: int(v) for k, v in (item.split("=") for item in fields.split())}
            row = counters("ATTR_ROW")
            elapsed = one(rf"POLICY_WINDOW {key} reader={reader} writer={writer} ns=(\d+)")
            size = 0 if name == "idle" else SIZE
            check(row["bytes"] == size and row["cap"] == (4096 if name.endswith("onepage") else 65536), "size/cap")
            for k in ("r", "w"):
                check(row[k+"calls"] == size // 4096 + row[k+"short"] + row[k+"intr"], "count")
            trial = {"ns": int(elapsed[1]), "payload": row}
            check(not size or trial["ns"] > 0, "clock")
            if system == "starry":
                qperf = counters("ATTR_QPERF")
                for direction, kind in (("read", "r"), ("write", "w")):
                    check(qperf["pipe_"+direction+"_bytes"] == size and qperf["pipe_"+direction+"_calls"] == row[kind+"calls"], "pipe accounting")
                trial["global_qperf"] = qperf
            elif system == "linux":
                trial["process_switches"] = counters("ATTR_LINUX")
            if name.endswith(("runs", "onepage")):
                record = one(rf"ATTR_RUNS {key} ((?:[RW]\d+/\d+)(?: [RW]\d+/\d+)*)")[1].split()
                sequence = [(s[0], *map(int, s[1:].split("/"))) for s in record]
                check(all(a[0] != b[0] for a, b in zip(sequence, sequence[1:])), "burst adjacency")
                for actor, k in (("W","w"), ("R","r")):
                    events = [(c, n) for side, c, n in sequence if side == actor]
                    check(sum(c for c, _ in events) == row[k+"calls"] - row[k+"intr"] and sum(n for _, n in events) == size, "burst coverage")
                trial["actor_changes"] = len(sequence) - 1
                trial["median_writer_burst_bytes"] = statistics.median(n for side, _, n in sequence if side == "W")
            samples.append(trial)
        output[name] = samples
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-host", type=Path)
    parser.add_argument("--selected", type=Path, help="production RV64 Starry freeze")
    parser.add_argument("--metrics", type=Path, help="same RV64 source plus qperf-metrics")
    parser.add_argument("--linux", type=Path, help="RV64 Linux 6.12.116 Image")
    parser.add_argument("--probe", type=Path, help="RV64 compiled probe.c")
    parser.add_argument("--placement", type=Path, help="same-host reference affinity.json")
    parser.add_argument("--output", type=Path, help="new output folder")
    args = parser.parse_args()
    if args.check_host:
        print(len(parse(args.check_host, "linux", guest=False)), "conditions passed")
        return
    if not all([args.selected,args.metrics,args.linux,args.probe,args.placement,args.output]):
        parser.error("supply --selected, --metrics, --linux, --probe, --placement and --output")
    reference = read(ROOT / "venuos/results/pipe-rv64-20261202/measured/results.json")["inputs"]
    reference["placement"] = {k: read(args.placement)[k] for k in pipe.PLACEMENT_KEYS}
    selected = args.selected.resolve()
    diagnostic = args.metrics.resolve()
    linux = args.linux.resolve()
    previous = read(ROOT / "venuos/results/pipe-switches-rv64-20261202/measured/results.json")["systems"]
    check(base.sha256(linux) == pipe.LINUX_SHA, "Linux kernel")
    output = args.output.resolve()
    output.mkdir(parents=True)
    (output / "pipe-policy").symlink_to(args.probe.resolve())
    disk = pipe.install(selected, output, ["pipe-policy"])
    digest = base.sha256(disk)
    results, errors = {}, {}
    for kind, stage in (("native",selected), ("linux",selected), ("starry",diagnostic)):
        try:
            manifest = read(stage / "manifest.json")
            asset = copy.deepcopy(manifest["assets"]["rv64"])
            if kind == "starry":
                check(asset["kernel_sha256"] == previous["starry"]["kernel"], "reused metrics freeze")
            else:
                check(asset["kernel_sha256"] == reference["starry_kernel"], "selected native freeze")
            check(asset["qemu_sha256"] == reference["qemu_sha256"] and asset["image_sha256"] == reference["original_disk_sha256"] and base.sha256(Path(asset["qemu"])) == asset["qemu_sha256"], "official assets")
            base.verify_kernel_files(stage / "assets/rv64", asset)
            system = "linux" if kind == "linux" else "starry"
            if kind == "linux":
                asset["kernel_sha256"] = {"Image": pipe.LINUX_SHA}
                asset.pop("symbol_archive_verified", None)
            asset.update(image=str(disk), image_sha256=digest)
            manifest.update(assets={"rv64":asset}, official_workload=False, guest_command="/pipe-policy "+kind,
                            measurement="pipe scheduling policy attribution", requested_node=reference["placement"]["node"], affinity_mode="qmp-vcpu", kernel_kind=system)
            trial = output / kind
            trial.mkdir()
            (trial/"assets").symlink_to(stage/"assets", target_is_directory=True)
            base.write_json(trial/"manifest.json", manifest)
            command = pipe.command(system, asset, disk, stage, linux)
            res = base.run_round(trial, manifest, "rv64", 1, 220, qemu_command=command)
            check(res["ok"] and res["script_exit"] == 0, "failed guest")
            actual = read(trial/"rv64-1/affinity.json")
            check(all(actual[k] == v for k, v in reference["placement"].items()), "affinity mismatch")
            log = trial/"rv64-1/console.log"
            results[kind] = {"rows":parse(log, kind),"console_sha256":base.sha256(log),"kernel":asset["kernel_sha256"]}
        except (OSError, ValueError, subprocess.SubprocessError) as exc:
            errors[kind] = str(exc)
    base.write_json(output/"status.json", {"complete":list(results),"errors":errors})
    check(len(results) == 3 and not errors, f"{output}: {errors}")
    results.update(scope="Four within-boot guest repeats per group, same frozen competition platform. SCHED_BATCH is a diagnostic counterfactual exclusively for these two processes. Native quiet windows have no payload event recording or qperf. Single and other_other_onepage are boundary controls.",
                   original_disk_sha256=reference["original_disk_sha256"], disk_sha256=digest, probe_sha256=base.sha256(args.probe.resolve()))
    base.write_json(output/"results.json", results)
    print(output, flush=True)


if __name__ == "__main__":
    main()
