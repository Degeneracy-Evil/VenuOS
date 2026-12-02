"""Recompute the short-read statistics from the archived guest serial logs."""
import argparse
import gzip
import hashlib
import importlib
import json
from pathlib import Path
import re
import sys
from statistics import median


def guest_run(directory, record, filename):
    raw = gzip.decompress((directory / filename).read_bytes())
    if hashlib.sha256(raw).hexdigest() != record["serial_sha256"]:
        raise ValueError(f"{filename} checksum mismatch")
    lines = raw.decode(errors="replace").splitlines()
    for marker in ("SHORT_READ_NAMESPACE_OK", "SHORT_READ_OK", "BUILDSTORM_SCRIPT_EXIT=0"):
        if lines.count(marker) != 1:
            raise ValueError(f"{filename} missing {marker}")
    samples = {name: [] for name in ("64", "256", "4096", "open")}
    for line in lines:
        hit = re.fullmatch(r"SHORT_READ (64|256|4096|open) (\d+) (\d+) (\d+) (\d+)", line)
        if hit:
            name = hit[1]
            iteration, elapsed_ns, operations, checksum = map(int, hit.groups()[1:])
            assert iteration == len(samples[name])
            assert operations == (1024 if name == "open" else 4096)
            samples[name].append([elapsed_ns, operations, checksum])
    assert all(len(rows) == 7 for rows in samples.values())
    compile_ns, = [int(line.split()[1]) for line in lines if line.startswith("SHORT_READ_COMPILE ")]
    return samples, {**{name: median(row[0] for row in rows) for name, rows in samples.items()},
                     "mini_compile": compile_ns}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path, help="results.json next to the serial logs")
    args = parser.parse_args()
    measured = json.loads(args.results.read_text())
    directory = args.results.parent
    ratios = []
    for number, pair in enumerate(measured["rounds"], 1):
        by_arm = {}
        for arm in ("control", "candidate"):
            record = pair[arm]
            samples, timings = guest_run(directory, record, f"probe-{number}-{arm}.log.gz")
            assert record["rows"] == samples and record["median_ns"] == timings
            by_arm[arm] = timings
        for case in pair["control"]["rows"]:
            assert [row[1:] for row in pair["control"]["rows"][case]] == [
                row[1:] for row in pair["candidate"]["rows"][case]]
        ratios.append({name: value / by_arm["control"][name]
                       for name, value in by_arm["candidate"].items()})
    assert len(ratios) == 3 and ratios == measured["gate"]["paired"]
    medians = {name: median(pair[name] for pair in ratios) for name in ratios[0]}
    eligible = (all(medians[name] <= 0.95 and all(pair[name] < 1 for pair in ratios)
                    for name in ("64", "256"))
                and all(medians[name] <= 1.03 for name in ("4096", "open")))
    assert medians == measured["gate"]["median_ratios"] and eligible == measured["gate"]["eligible"]
    if "la64_correctness" in measured:
        guest_run(directory, measured["la64_correctness"], "la64-candidate.log.gz")
    for number, pair in enumerate(measured["official"], 1):
        for arm, record in pair.items():
            raw = gzip.decompress((directory / f"official-{number}-{arm}.log.gz").read_bytes())
            assert hashlib.sha256(raw).hexdigest() == record["serial_sha256"]
            times = re.findall(rb"BUILDSTORM_COMPILE mode=multi ok=true elapsed_s=([\d.]+)", raw)
            assert len(times) == 1 and float(times[0]) == record["elapsed_s"]
    scores = measured.get("official_cagent_candidate", {})
    if scores:
        scripts = next((parent / "scripts" for parent in directory.resolve().parents
                        if (parent / "scripts" / "run-cagent.py").is_file()), None)
        if scripts is None:
            raise ValueError("Run within the repository to use its pinned CAgent judge")
        sys.path.insert(0, str(scripts))
        judge = importlib.import_module("run-cagent")
        for arch, record in scores.items():
            serial = gzip.decompress((directory / f"cagent-{arch}.log.gz").read_bytes())
            assert hashlib.sha256(serial).hexdigest() == record["serial_sha256"]
            cases, complete = judge.score(serial.decode(errors="replace"))
            assert complete == record["complete"] and cases == record["cases"]
            assert sum(case["pass"] for case in cases) == record["passed"]
    info = directory / "validation.json"
    if info.is_file():
        verification = json.loads(info.read_text())
        for label, result in verification.items():
            if "sha256" in result:
                raw = gzip.decompress((directory / f"{label}.log.gz").read_bytes())
                assert hashlib.sha256(raw).hexdigest() == result["sha256"]
    print(json.dumps({"median_ratios": medians, "eligible": eligible}, indent=2))


if __name__ == "__main__":
    main()
