"""Validate a completed three-pair campaign and tabulate time separately from phase costs."""
import argparse
import json
from pathlib import Path
from statistics import median

from run import ROW, check

ORDER = (("native-a", "candidate-a"), ("candidate-b", "native-b"), ("native-c", "candidate-c"))
STAGES = ["plan_acquire", "plan_drain", "plan_reacquire", "mm_plan_wait", "mm_plan_hold",
          "leaf_admit_wait", "leaf_admit_hold", "leaf_commit_wait", "leaf_commit_hold",
          "mm_apply_wait", "mm_apply_hold", "batch_apply_wait", "batch_apply_hold", "fault_handled"]


def diagnostics(directory):
    windows = []
    for line in (directory / "console.log").read_text(errors="replace").splitlines():
        match = ROW.fullmatch(line)
        if match:
            windows.append({"threads": int(match[1]), "round": int(match[2]), "stages": {}})
        elif line.startswith("hist "):
            _, stage, total, maximum, *buckets = line.split()
            if stage in STAGES:
                assert len(buckets) == 32 and stage not in windows[-1]["stages"]
                windows[-1]["stages"][stage] = dict(count=sum(map(int, buckets)),
                                                    total_ns=int(total), max_ns=int(maximum))
    for row in windows:
        s = row["stages"]
        assert set(s) == set(STAGES)
        assert s["mm_plan_wait"]["total_ns"] == sum(
            s[name]["total_ns"] for name in ("plan_acquire", "plan_drain", "plan_reacquire"))
        assert s["plan_drain"]["count"] == s["plan_reacquire"]["count"]
        assert s["plan_acquire"]["count"] == s["mm_plan_hold"]["count"]
        for name in ("leaf_admit", "leaf_commit", "batch_apply", "mm_apply", "mm_plan"):
            assert s[name + "_wait"]["count"] == s[name + "_hold"]["count"]
    return windows


def report(root):
    runs = {}
    placements = set()
    for label in ("diag-1", "native-1", *(name for pair in ORDER for name in pair)):
        directory = root / label
        placement = json.loads((directory / "placement.json").read_text())
        check(directory, label == "diag-1", placement["node"])
        placements.add((placement["node"], tuple(placement["vcpu_cpus"]), tuple(placement["emulator_cpus"])))
        rows = []
        for line in (directory / "console.log").read_text(errors="replace").splitlines():
            if match := ROW.fullmatch(line):
                n, rnd, ns, faults, checksum = map(int, match.groups())
                rows.append(dict(threads=n, round=rnd, ns=ns, pgfault=faults, checksum=checksum))
        runs[label] = rows
    assert len(placements) == 1
    node, vcpus, emulator = next(iter(placements))
    pairs = {}
    for n in (1, 8):
        values = []
        for pair in ORDER:
            medians = {label.partition("-")[0]: median(row["ns"] for row in runs[label] if row["threads"] == n)
                       for label in pair}
            values.append(dict(order=pair, **medians, ratio=medians["candidate"] / medians["native"]))
        pairs[n] = {"pairs": values, "median_ratio": median(p["ratio"] for p in values)}
    accepted = (pairs[8]["median_ratio"] <= 0.95
                and sum(p["ratio"] < 1.0 for p in pairs[8]["pairs"]) >= 2
                and pairs[1]["median_ratio"] <= 1.05)
    return dict(placement=dict(node=node, vcpus=vcpus, emulator=emulator),
                native_rows={k: v for k, v in runs.items() if k != "diag-1"},
                diagnostics=diagnostics(root / "diag-1"), comparison=pairs, performance_gate=accepted)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    print(json.dumps(report(parser.parse_args().directory), indent=2))
