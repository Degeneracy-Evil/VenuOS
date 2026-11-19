"""Compare the same PI diagnostic stages for the frozen LA64 builds."""
import argparse
import json
from pathlib import Path

output = Path(__file__).resolve().parent
control = output.parent / "pi-balance-reasons-20261119"

STAGES = ("pi_runnable_to_selected", "pi_runnable_to_on_cpu", "pi_selection_other_cpu",
          "pi_other_cpu_balance_split", "pi_handoff_to_claim")


def read(folder, phase):
    return json.loads((folder / phase / "fault-metrics.json").read_text())


def summarize(report):
    stages = report["stages"]
    rows = {name: dict(stages[name]) for name in STAGES}
    for row in rows.values():
        row["mean_us"] = row["total_ns"] / row["count"] / 1000 if row["count"] else None
        del row["buckets"]
    ready = stages["pi_runnable_to_selected"]
    cross = stages["pi_selection_other_cpu"]
    lock = report["pi_target"]
    files = [row for row in report["files_by_wait"]
             if (row["device"], row["inode"]) == (lock["device"], lock["inode"])]
    publish_count = sum(row["count"] for row in files)
    wait_ns = sum(row["wait_ns"] for row in files)
    return dict(
        stages=rows,
        trigger=report.get("trigger"), offset_s=report["offset_s"],
        cross_cpu_percent=cross["count"] / ready["count"] * 100,
        cross_cpu_time_percent=cross["total_ns"] / ready["total_ns"] * 100,
        ownerless_percent=stages["pi_handoff_to_claim"]["total_ns"]
        / (report["end_ns"] - report["begin_ns"]) * 100,
        target_publication_count=publish_count,
        target_publication_wait_ns=wait_ns,
        target_mean_publication_wait_us=wait_ns / publish_count / 1000,
        pi_balance=[row for row in report["pi_balance"] if row["count"]],
    )


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("phase", choices=("la64-smoke", "la64-rdif-pcie"))
phase = parser.parse_args().phase
print(json.dumps({k: summarize(read(v, phase))
                  for k, v in (("control", control), ("candidate", output))}, indent=2))
