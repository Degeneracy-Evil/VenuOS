from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime
import importlib
import json
from pathlib import Path
import statistics
import subprocess
import sys
import time

out = Path(__file__).resolve().parent
root = out.parents[2]
sys.path.insert(0, str(root / "venuos/scripts"))
ab = importlib.import_module("buildstorm-ab")
fault = importlib.import_module("buildstorm-fault-metrics")
pinning = importlib.import_module("qemu_pinning")
base = ab.base
before = out.parent / "idle-pull-20261119"


def read(path):
    return json.loads(path.read_text())


def state(name, status, **fields):
    base.write_json(out / f"{name}-supervisor.json", dict(
        state=status, updated=datetime.now().astimezone().isoformat(timespec="seconds"), **fields,
    ))


def execute(name, script, args, cpus):
    cmd = ["taskset", "--cpu-list", ",".join(map(str, cpus)),
           "python3", f"venuos/scripts/{script}.py", *map(str, args)]
    with (out / f"{name}.stdout").open("xb") as stream:
        proc = subprocess.Popen(cmd, cwd=root, stdin=subprocess.DEVNULL, stdout=stream,
                                stderr=subprocess.STDOUT)
        state(name, "running", pid=proc.pid, command=cmd)
        if proc.wait():
            state(name, "failed", exit=proc.returncode)
            raise RuntimeError(f"{name} failed")
    state(name, "complete")


def wait_prepared(paths):
    deadline = time.monotonic() + 1500
    while time.monotonic() < deadline:
        statuses = [read(path / "status.json") if (path / "status.json").exists() else {}
                    for path in paths]
        if any(status.get("state") == "failed" for status in statuses):
            raise RuntimeError(statuses)
        if all(status.get("state") == "prepared" for status in statuses):
            return
        time.sleep(5)
    raise TimeoutError(f"waiting for: {paths}")


def input_for_node(prepared, name, node):
    target = out / "inputs" / name
    target.mkdir(parents=True)
    (target / "assets").symlink_to(prepared / "assets", target_is_directory=True)
    manifest = read(prepared / "manifest.json")
    manifest["requested_node"] = node
    base.write_json(target / "manifest.json", manifest)
    return target


def cpus_for(cores):
    return sorted(set().union(*(core.siblings for core in cores)))


def placement(run, arch, cpus, node):
    result = read(run / f"{arch}-1/affinity.json")
    actual = {key: result[key] for key in ("node", "vcpu_cpus", "emulator_cpus", "reserved_cpus")}
    assert result["state"] == "exited" and actual["reserved_cpus"] == cpus and actual["node"] == node
    return actual


def timing_pair(arch, pair, cpus, node, order, sources):
    actual = None
    rows = []
    for variant in order:
        name = f"{arch}-timing-{pair}-{variant}"
        state(f"{arch}-pair-{pair}", "running", variant=variant, completed=len(rows), cpus=cpus)
        target = out / name
        execute(name, "buildstorm-profile", [
            "run", "--arch", arch, "--node", node, "--mode", "control",
            "--prepared", sources[variant], "--output", target,
        ], cpus)
        pin = placement(target, arch, cpus, node)
        if actual is not None:
            assert actual == pin
        actual = pin
        result = read(target / "result.json")
        assert read(target / "status.json") == dict(state="complete", result=result)
        assert result["ok"] and result["script_exit"] == 0 and result["elapsed_s"] > 0
        raw = (target / f"{arch}-1/console.log").read_text(errors="replace")
        matches = base.COMPILE.findall(raw)
        assert len(matches) == 1 and base.EXIT.findall(raw) == ["0"]
        elapsed, vcpus, size = matches[0]
        assert float(elapsed) == result["elapsed_s"] and int(vcpus) == base.TARGETS[arch][1]
        manifest = read(target / "manifest.json")
        source = read(sources[variant] / "manifest.json")
        assert manifest["commit"] == source["commit"] and manifest["assets"] == source["assets"]
        assert manifest["measurement"] == "control" and not manifest.get("qemu_extra_args")
        assert manifest["guest_command"] == "/bin/sh /glibc/buildstorm_testcode.sh"
        rows.append(dict(pair=pair, variant=variant, placement=pin, artifact_bytes=int(size), result=result))
        base.write_json(out / f"{arch}-pair-{pair}.json", rows)
    state(f"{arch}-pair-{pair}", "complete")
    return rows


def summarize(pairs):
    samples = {variant: [row["result"]["elapsed_s"] for pair in pairs for row in pair
                         if row["variant"] == variant] for variant in ("control", "candidate")}
    stats = {key: dict(samples_s=values, mean_s=statistics.mean(values),
                       median_s=statistics.median(values), sample_stddev_s=statistics.stdev(values))
             for key, values in samples.items()}
    gains = []
    by_first = {"control": [], "candidate": []}
    pairs_s = []
    for pair in pairs:
        vals = {row["variant"]: row["result"]["elapsed_s"] for row in pair}
        gain = 100 * (1 - vals["candidate"] / vals["control"])
        first = pair[0]["variant"]
        gains.append(gain)
        by_first[first].append(gain)
        pairs_s.append(dict(**vals, ran_first=first, speedup_percent=gain))
    return dict(variants=stats, pairs=pairs_s, mean_paired_speedup_percent=statistics.mean(gains),
                sd_paired_speedup_percent=statistics.stdev(gains),
                ratio_of_means_speedup_percent=100 * (1 - stats["candidate"]["mean_s"] / stats["control"]["mean_s"]),
                by_first_variant=by_first)


def timing(arch, node, groups, inputs, orders):
    sources = {key: input_for_node(value, f"{arch}-timing-{key}", node)
               for key, value in inputs.items()}
    source_manifests = {key: read(value / "manifest.json") for key, value in sources.items()}
    assert source_manifests["control"]["build_config"]["sha256"] == source_manifests["candidate"]["build_config"]["sha256"]
    ab.validate_inputs(sources["control"], sources["candidate"], arch)
    base.write_json(out / f"{arch}-timing-plan.json", dict(
        inputs=source_manifests, node=node, cores=groups, orders=orders,
    ))
    with ThreadPoolExecutor(max_workers=len(groups)) as pool:
        futures = [pool.submit(timing_pair, arch, pair, cpus, node, order, sources)
                   for pair, (cpus, order) in enumerate(zip(groups, orders, strict=True), 1)]
        pairs = [f.result() for f in as_completed(futures)]
    pairs.sort(key=lambda rows: rows[0]["pair"])
    assert len({row["artifact_bytes"] for pair in pairs for row in pair}) == 1
    summary = summarize(pairs)
    if arch == "la64":
        prior_plan = read(before / "timing-plan.json")
        assert [pair["physical_cpu_set"] for pair in prior_plan["pairs"]] == groups
        assert [list(reversed(pair["order"])) for pair in prior_plan["pairs"]] == list(orders)
        assert {key: item["commit"] for key, item in prior_plan["inputs"].items()} == {
            key: item["commit"] for key, item in source_manifests.items()
        }
        previous = [read(before / f"timing-pair-{i}.json") for i in range(1, 4)]
        summary["previous"] = summarize(previous)
        summary["pooled_same_groups_with_reversed_order"] = summarize(previous + pairs)
    base.write_json(out / f"{arch}-timing-comparison.json", summary)
    state(f"{arch}-timing", "complete")


def probe_run(variant, source, cpus, node, smoke=False):
    arch = "rv64"
    name = f"{arch}-probe-{variant}" + ("-smoke" if smoke else "")
    run = out / name
    options = (["--smoke", "--start", "0", "--seconds", "12"] if smoke
               else ["--trigger-crate", "rdif-pcie", "--seconds", "30"])
    execute(name, "buildstorm-fault-metrics", [
        "--arch", arch, "--prepared", source, "--output", run,
        "--device", "64512", "--inode", "139764", *options,
    ], cpus)
    actual = placement(run, arch, cpus, node)
    result = read(run / f"{arch}-1/result.json")
    assert read(run / "status.json") == dict(state="complete", result=result)
    assert result["ok"] and result["script_exit"] == 0
    manifest = read(run / "manifest.json")
    raw = (run / f"{arch}-1/console.log").read_text(errors="replace")
    report = fault.recover(raw, 0, 12 if smoke else 30, trigger_crate=None if smoke else "rdif-pcie")
    fault.resolve_image_paths(report, manifest["assets"][arch]["image"])
    assert report == read(run / "fault-metrics.json")
    return actual


def summarize_probe(folder):
    report = read(folder / "fault-metrics.json")
    stages = report["stages"]
    wanted = ("pi_runnable_to_on_cpu", "pi_runnable_to_selected", "pi_selected_to_on_cpu",
              "pi_selection_split", "pi_selection_other_cpu", "pi_selection_missing_entry",
              "pi_selection_out_of_order", "pi_runnable_to_scheduler", "pi_scheduler_to_selected",
              "pi_other_cpu_balance_split", "pi_runnable_to_balance_send", "pi_balance_send_to_selected",
              "pi_handoff_to_claim")
    rows = {}
    for name in wanted:
        row = dict(stages[name])
        del row["buckets"]
        row["mean_ns"] = row["total_ns"] / row["count"] if row["count"] else None
        rows[name] = row
    longest = rows["pi_runnable_to_on_cpu"]["max_ns"]
    same_cpu_before = max(rows[key]["max_ns"] for key in
                          ("pi_selection_split", "pi_selection_missing_entry", "pi_selection_out_of_order"))
    switch = rows["pi_selected_to_on_cpu"]["max_ns"]
    cross = rows["pi_selection_other_cpu"]
    unclassified = (rows["pi_runnable_to_on_cpu"]["count"] != rows["pi_runnable_to_selected"]["count"])
    max_path = "unknown"
    if not unclassified:
        if longest > same_cpu_before + switch:
            max_path = "cross_cpu"
        elif longest > cross["max_ns"] + switch:
            max_path = "same_cpu"
    return dict(
        offset_s=report["offset_s"], trigger=report.get("trigger"), stages=rows,
        cross_percent=100 * cross["count"] / rows["pi_runnable_to_selected"]["count"],
        max_on_cpu_path_if_resolved=max_path,
        same_cpu_on_cpu_upper_bound_ns=same_cpu_before + switch,
        cross_cpu_on_cpu_upper_bound_ns=cross["max_ns"] + switch,
        ownerless_percent=100 * rows["pi_handoff_to_claim"]["total_ns"] / (report["end_ns"] - report["begin_ns"]),
        balance=[row for row in report.get("pi_balance", []) if row["count"]],
    )


def rv_probe(paths, cpus, node):
    state("rv64-probe", "preparing")
    wait_prepared(list(paths.values()))
    sources = {key: input_for_node(value, f"rv64-probe-{key}", node) for key, value in paths.items()}
    ab.validate_inputs(sources["control"], sources["candidate"], "rv64")
    state("rv64-probe", "smoke")
    probe_run("candidate", sources["candidate"], cpus, node, smoke=True)
    state("rv64-probe", "control")
    left = probe_run("control", sources["control"], cpus, node)
    state("rv64-probe", "candidate")
    right = probe_run("candidate", sources["candidate"], cpus, node)
    assert left == right
    result = {key: summarize_probe(out / f"rv64-probe-{key}") for key in sources}
    base.write_json(out / "rv64-probe-comparison.json", result)
    state("rv64-probe", "complete")


def main():
    state("experiment", "preparing")
    arch_pairs = {
        "la64": [pair["physical_cpu_set"] for pair in read(before / "timing-plan.json")["pairs"]],
        "rv64": [],
    }
    rv_cores = [core for core in pinning.host_cores() if core.node == 1]
    size = base.TARGETS["rv64"][1] + 2
    assert len(rv_cores) >= 4 * size
    arch_pairs["rv64"] = [cpus_for(rv_cores[i:i + size]) for i in range(0, 3 * size, size)]
    probe_cpus = cpus_for(rv_cores[3 * size:4 * size])
    all_groups = arch_pairs["la64"] + arch_pairs["rv64"] + [probe_cpus]
    assert len(set().union(*map(set, all_groups))) == sum(map(len, all_groups))
    rv_sources = {kind: {key: out / f"prepared-rv64-{key}-{kind}"
                         for key in ("control", "candidate")} for kind in ("timing", "probe")}
    la_sources = {key: before / name for key, name in (
        ("control", "prepared-control"), ("candidate", "prepared-candidate-timing"),
    )}
    la_profile = {key: summarize_probe(path) for key, path in (
        ("control", out.parent / "pi-balance-reasons-20261119/la64-rdif-pcie"),
        ("candidate", before / "la64-rdif-pcie"),
    )}
    base.write_json(out / "la64-prior-tail-comparison.json", la_profile)
    with ThreadPoolExecutor(max_workers=3) as pool:
        probe = pool.submit(rv_probe, rv_sources["probe"], probe_cpus, 1)
        wait_prepared(list(rv_sources["timing"].values()))
        state("experiment", "dual-architecture-timing")
        la = pool.submit(timing, "la64", 0, arch_pairs["la64"], la_sources,
                         [["candidate", "control"], ["control", "candidate"], ["candidate", "control"]])
        rv = pool.submit(timing, "rv64", 1, arch_pairs["rv64"], rv_sources["timing"],
                         [["control", "candidate"], ["candidate", "control"], ["control", "candidate"]])
        for done in as_completed((probe, la, rv)):
            done.result()
    state("experiment", "complete")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        state("experiment", "failed", error=f"{type(error).__name__}: {error}")
        raise
