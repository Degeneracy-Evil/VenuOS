"""Check raw timing results and compare verified Linux file-cache conditions."""
import csv
import importlib
import json
import math
from pathlib import Path
import statistics
import sys

root = Path(__file__).resolve().parents[2]
folder = Path(__file__).resolve().parent
sys.path.insert(0, str(root / "venuos/scripts"))
base = importlib.import_module("buildstorm-baseline")


def load(path):
    return json.loads(path.read_text())


def host_stats(path, phases):
    with path.open() as stream:
        rows = list(csv.DictReader(stream, delimiter="\t"))
    begin, end = (phases[name] for name in ("compile_begin_s","compile_end_s"))
    previous = None
    cpu_seconds = 0
    reads_before_compile = []
    reads = []
    for line in rows:
        timestamp = float(line["elapsed_s"])
        if previous is not None and previous < end and timestamp > begin:
            span = min(end,timestamp)-max(begin,previous)
            cpu_seconds += float(line["cpu_percent"]) / 100 * span
        previous = timestamp
        if timestamp < begin:
            reads_before_compile.append(int(line["read_bytes"]))
        if begin <= timestamp <= end:
            reads.append(int(line["read_bytes"]))
    assert len(reads)>1 and reads[-1]>=reads[0]
    return dict(timed_qemu_cpu_s=cpu_seconds, timed_host_read_bytes=reads[-1]-reads[0],
                timed_host_wall_s=end-begin, precompile_wall_s=begin,
                precompile_host_read_bytes=reads_before_compile[-1],
                last_qemu_read_bytes=int(rows[-1]["read_bytes"]))


def read_lane(plan):
    rows = []
    candidates = load(folder/plan["name"]/"rounds.json")
    assert len(candidates) == len(plan["rounds"])
    for result, step in zip(candidates,plan["rounds"],strict=True):
        output=Path(step["output"])
        run=output/f"{plan['arch']}-1"
        raw=(run/"console.log").read_text(errors="replace")
        assert base.EXIT.findall(raw)==["0"]
        matches=base.COMPILE.findall(raw)
        assert len(matches)==1
        elapsed, cores, size = matches[0]
        assert float(elapsed)==result["timing"]["elapsed_s"]
        assert int(cores)==base.TARGETS[plan["arch"]][1] and int(size)==result["artifact_bytes"]
        assert result["residency"]==load(output/"cache-residency.json")
        assert load(output/"status.json")["state"]=="complete"
        if step["cache"]=="clear":
            assert result["residency"]["before_qemu"]<=8*1024**2
        pin=load(run/"affinity.json")
        assert pin["reserved_cpus"]==plan["cpus"]
        assert pin["command"][pin["command"].index("-accel")+1]=="tcg,thread=multi"
        assert result["timing"]==load(run/"result.json")
        stats=host_stats(run/"host.tsv",result["timing"]["phases"])
        rows.append({**result,**stats})
    return rows


def paired_estimate(by_order):
    return dict(
        geometric_ratio_by_first={variant:statistics.geometric_mean(values)
                                  for variant,values in by_order.items()},
        order_balanced_speedup_percent=100*(1-math.exp(statistics.mean(
            statistics.mean(map(math.log,values)) for values in by_order.values()))),
    )


def summarize(pairs,key):
    ratios={}
    for pair in pairs:
        by_variant={row["variant"]:row["timing"]["elapsed_s"] if key=="elapsed_s" else row[key] for row in pair}
        ratios.setdefault(pair[0]["variant"],[]).append(by_variant["candidate"]/by_variant["control"])
    return paired_estimate(ratios)


plan=load(folder/"plan.json")
assert len({(lane["image"]["device"],lane["image"]["inode"]) for lane in plan})==len(plan)
cases={lane["name"]:read_lane(lane) for lane in plan}
for arch in ("la64","rv64"):
    cases[f"{arch}-cold-adjusted"]={
        key:summarize([cases[f"{arch}-pair-{i}"] for i in (1,2,3)],key)
        for key in ("elapsed_s","timed_host_wall_s","timed_qemu_cpu_s")
    }
    previous=load(folder.parent/"idle-pull-repeat-20261119"/f"{arch}-timing-comparison.json")
    if arch=="la64":
        previous=previous["pooled_same_groups_with_reversed_order"]
    by_order={}
    for pair in previous["pairs"]:
        by_order.setdefault(pair["ran_first"],[]).append(pair["candidate"]/pair["control"])
    cases[f"{arch}-prior-verified-image-adjusted"]=paired_estimate(by_order)
if (folder/"la64-repeats.json").exists():
    summaries=load(folder/"la64-repeats.json")
    cases["la64-repetitions"]=[]
    for replay in summaries:
        pair=replay["pair"]
        original=next(lane for lane in plan if lane["name"]==f"la64-pair-{pair}")
        repeated=load(folder/f"la64-repeat-{pair}"/"plan.json")
        assert repeated["image"]==original["image"] and repeated["cpus"]==original["cpus"]
        repeat=read_lane(repeated)[0]
        prior=cases[original["name"]][-1]
        assert repeat["variant"]==prior["variant"]==replay["variant"]
        assert repeat["timing"]==replay["repeat"]["timing"]
        cases["la64-repetitions"].append(dict(pair=pair,prior=prior,repeat=repeat,
                                                 speedup_percent=replay["speedup_percent"]))
print(json.dumps(cases,indent=2))
