from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime
import importlib
import json
from pathlib import Path
import statistics
import subprocess
import sys
import time

output = Path(__file__).resolve().parent
root = output.parents[2]
sys.path.insert(0, str(root / "venuos/scripts"))
ab = importlib.import_module("buildstorm-ab")
fault = importlib.import_module("buildstorm-fault-metrics")
pinning = importlib.import_module("qemu_pinning")
base = ab.base
prior = root / "venuos/logs/pi-balance-reasons-20261119"
arch = "la64"


def read(path):
    return json.loads(path.read_text())


def state(name, status, **fields):
    base.write_json(output / f"{name}-supervisor.json", dict(
        state=status, updated=datetime.now().astimezone().isoformat(timespec="seconds"), **fields,
    ))


def execute(name, script, args, cpus=None):
    prefix = [] if cpus is None else ["taskset", "--cpu-list", ",".join(map(str, cpus))]
    cmd = [*prefix, "python3", f"venuos/scripts/{script}.py", *map(str, args)]
    with (output / f"{name}.stdout").open("xb") as stream:
        proc = subprocess.Popen(cmd, cwd=root, stdin=subprocess.DEVNULL, stdout=stream,
                                stderr=subprocess.STDOUT)
        state(name, "running", pid=proc.pid, command=cmd)
        if proc.wait():
            state(name, "failed", exit=proc.returncode)
            raise RuntimeError(f"{name} failed")
    state(name, "complete")


def prepare(name, config):
    target = output / name
    execute(name, "buildstorm-ab", [
        "--arch", arch, "--control", prior / "prepared-la64",
        "--prepare-config", root / "venuos/configs" / config, "--output", target,
    ])
    assert read(target / "status.json")["state"] == "prepared"
    return target


def probe(phase, prepared, options):
    target = output / phase
    execute(phase, "buildstorm-fault-metrics", [
        "--arch", arch, "--prepared", prepared, "--output", target,
        "--device", "64512", "--inode", "51658", *options,
    ])
    manifest = read(target / "manifest.json")
    control = read(prior / phase / "manifest.json")
    for key in ("image_sha256", "qemu_sha256", "smp", "memory"):
        assert manifest["assets"][arch][key] == control["assets"][arch][key], key
    assert manifest["pi_target"] == control["pi_target"]
    assert manifest["fault_window"] == control["fault_window"]
    placement = affinities(target)
    assert placement == affinities(prior / phase), (placement, affinities(prior / phase))
    raw = (target / f"{arch}-1/console.log").read_text(errors="replace")
    window = manifest["fault_window"]
    report = fault.recover(raw, window.get("start_seconds", 0), window["duration_seconds"],
                           trigger_crate=window.get("trigger_crate"))
    fault.resolve_image_paths(report, manifest["assets"][arch]["image"])
    assert report == read(target / "fault-metrics.json")
    result = read(target / f"{arch}-1/result.json")
    assert result["ok"] and result["script_exit"] == 0
    base.write_json(output / f"{phase}-summary.json", dict(
        kernel=manifest["commit"], result=result, affinity=placement, offset_s=report["offset_s"],
        pi_balance=report["pi_balance"], stages={k: v for k, v in report["stages"].items()
                                                if k.startswith("pi_")},
    ))


def affinities(target):
    raw = read(target / f"{arch}-1/affinity.json")
    return {key: raw[key] for key in ("node", "vcpu_cpus", "emulator_cpus", "reserved_cpus")}


def await_control():
    prepared = output / "prepared-control"
    deadline = time.monotonic() + 1800
    while time.monotonic() < deadline:
        path = prepared / "status.json"
        if path.exists():
            status = read(path)
            if status["state"] == "prepared":
                return prepared
            if status["state"] == "failed":
                raise RuntimeError(status)
        time.sleep(5)
    raise TimeoutError("control kernel was not prepared")


def input_for_node(prepared, name, node):
    target = output / "timing-inputs" / name
    target.mkdir(parents=True)
    (target / "assets").symlink_to(prepared / "assets", target_is_directory=True)
    manifest = read(prepared / "manifest.json")
    manifest["requested_node"] = node
    base.write_json(target / "manifest.json", manifest)
    return target


def run_timing_pair(pair, cpus, order, sources):
    status_name = f"timing-pair-{pair}"
    placement = None
    result = []
    for variant in order:
        name = f"timing-{pair}-{variant}"
        state(status_name, "running", variant=variant, completed=len(result), cpus=cpus)
        target = output / name
        execute(name, "buildstorm-profile", [
            "run", "--arch", arch, "--node", 0, "--mode", "control",
            "--prepared", sources[variant], "--output", target,
        ], cpus)
        actual = affinities(target)
        assert actual["reserved_cpus"] == cpus and actual["node"] == 0, actual
        if placement is not None:
            assert placement == actual, actual
        placement = actual
        sample = read(target / "result.json")
        assert sample["ok"] and sample["script_exit"] == 0 and sample["elapsed_s"] > 0
        result.append(dict(pair=pair, variant=variant, result=sample))
        base.write_json(output / f"timing-pair-{pair}.json", result)
    state(status_name, "complete")
    return result


def timing(control, candidate):
    sources = {variant: input_for_node(prepared, variant, 0)
               for variant, prepared in [("control", control), ("candidate", candidate)]}
    ab.validate_inputs(sources["control"], sources["candidate"], arch)
    physical = [core for core in pinning.host_cores() if core.node == 0]
    group_size = base.TARGETS[arch][1] + 2
    assert len(physical) >= 3 * group_size
    groups = [sorted(set().union(*(core.siblings for core in physical[i:i + group_size])))
              for i in range(0, 3 * group_size, group_size)]
    orders = [("control", "candidate"), ("candidate", "control"), ("control", "candidate")]
    base.write_json(output / "timing-plan.json", dict(
        inputs={variant: read(path / "manifest.json") for variant, path in sources.items()},
        design="three paired rounds on disjoint physical cores; same cores within each pair",
        pairs=[dict(pair=pair, physical_cpu_set=cpus, order=order)
               for pair, (cpus, order) in enumerate(zip(groups, orders, strict=True), 1)],
    ))
    with ThreadPoolExecutor(max_workers=3) as pool:
        futures = [pool.submit(run_timing_pair, pair, cpus, order, sources)
                   for pair, (cpus, order) in enumerate(zip(groups, orders, strict=True), 1)]
        pairs = [future.result() for future in as_completed(futures)]
    pairs.sort(key=lambda rows: rows[0]["pair"])
    samples = [row for pair in pairs for row in pair]
    summary = ab.summarize(samples, 3)
    diffs = []
    for pair in pairs:
        elapsed = {row["variant"]: row["result"]["elapsed_s"] for row in pair}
        diffs.append(100 * (elapsed["candidate"] / elapsed["control"] - 1))
    summary.update(paired_change_percent=diffs, paired_median_change_percent=statistics.median(diffs))
    base.write_json(output / "timing-comparison.json", summary)


def main():
    state("experiment", "prepare")
    profile = prepare("prepared-candidate-probe", "build-loongarch64-qemu-fault-metrics.toml")
    candidate = prepare("prepared-candidate-timing", "build-loongarch64-qemu.toml")
    control = await_control()
    state("experiment", "smoke")
    probe("la64-smoke", profile, ["--smoke", "--start", "0", "--seconds", "12"])
    state("experiment", "formal-profile-and-timing")
    with ThreadPoolExecutor(max_workers=2) as pool:
        formal = pool.submit(probe, "la64-rdif-pcie", profile,
                             ["--trigger-crate", "rdif-pcie", "--seconds", "30"])
        speed = pool.submit(timing, control, candidate)
        for finished in as_completed((formal, speed)):
            finished.result()
    state("experiment", "complete")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        state("experiment", "failed", error=f"{type(error).__name__}: {error}")
        raise
