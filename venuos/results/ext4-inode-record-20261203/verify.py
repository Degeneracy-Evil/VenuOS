"""Recompute the metadata and compiler medians from the six archived console logs."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import re
from statistics import median

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("results", type=Path)
args = parser.parse_args()
measured = json.loads(args.results.read_text())
directory = args.results.resolve().parent
operations = ("open-read-close", "set-stat", "stat")
paired = []
for index, pair in enumerate(measured["rounds"], 1):
    observed = {}
    for arm, saved in pair.items():
        raw = gzip.decompress((directory / f"pair-{index}-{arm}.log.gz").read_bytes())
        assert hashlib.sha256(raw).hexdigest() == saved["serial"]
        lines = raw.decode(errors="replace").splitlines()
        for marker in ("METADATA_OK", "MINI_OK", "BUILDSTORM_SCRIPT_EXIT=0"):
            assert lines.count(marker) == 1
        rows = {key: [] for key in (*operations, "cargo")}
        for line in lines:
            if match := re.fullmatch(r"METADATA_ROUND (\d+) (\d+) (\d+)", line):
                operation, repetition, elapsed_ns = map(int, match.groups())
                samples = rows[operations[operation]]
                assert repetition == len(samples)
                samples.append(elapsed_ns)
            elif match := re.fullmatch(r"MINI_ROUND (\d+) ([\d.]+)", line):
                assert int(match[1]) == len(rows["cargo"])
                rows["cargo"].append(round(float(match[2]) * 1e9))
        assert rows == saved["rows_ns"]
        assert all(len(rows[key]) == 5 for key in operations) and len(rows["cargo"]) == 4
        observed[arm] = {key: median(values[1:]) for key, values in rows.items()}
        assert observed[arm] == saved["median_ns"]
    paired.append({key: value / observed["control"][key] for key, value in observed["candidate"].items()})
assert len(paired) == 3 and paired == measured["ratios"]
medians = {key: median(row[key] for row in paired) for key in paired[0]}
assert medians == measured["paired_medians"]
eligible = (any(medians[key] <= .95 and sum(row[key] < 1 for row in paired) >= 2
                for key in operations[:2]) and all(value <= 1.03 for value in medians.values()))
assert eligible == measured["eligible"]
print(json.dumps({"paired_medians": medians, "eligible": eligible}, indent=2))
