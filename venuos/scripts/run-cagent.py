#!/usr/bin/env python3
"""Run the image's CAgent suite against one frozen StarryOS kernel."""

import argparse
import importlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys


baseline = importlib.import_module("buildstorm-baseline")
JUDGE = baseline.ROOT / "venuos/upstream/buildstorm/judge_cagent-glibc.py"
GROUP = "cagent-glibc"


def score(console):
    lines = console.splitlines()
    start = f"#### OS COMP TEST GROUP START {GROUP} ####"
    end = f"#### OS COMP TEST GROUP END {GROUP} ####"
    complete = lines.count(start) == lines.count(end) == 1 and lines.index(start) < lines.index(end)
    group = "\n".join(lines[lines.index(start) + 1:lines.index(end)]) if complete else console
    judged = subprocess.run(
        [sys.executable, str(JUDGE)], input=group, text=True, capture_output=True, check=True,
    )
    cases = json.loads(judged.stdout)
    expected = [case["name"].removeprefix("cagent ") for case in cases]
    observed = re.findall(r"(?m)^testcase cagent (\S+) (?:pass|reject) \d+\s*$", group)
    return cases, complete and sorted(observed) == sorted(expected)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="directory containing a frozen manifest and assets")
    parser.add_argument("output", type=Path, help="new directory for this run")
    parser.add_argument("--arch", choices=baseline.TARGETS, required=True)
    parser.add_argument("--node", type=int, default=1)
    args = parser.parse_args()
    source, output = args.source.resolve(), args.output.resolve()
    saved = json.loads((source / "manifest.json").read_text())
    asset = saved["assets"][args.arch]
    if saved.get("kernel_kind") != "starry":
        parser.error("CAgent requires a frozen StarryOS kernel")
    baseline.verify_kernel_files(source / "assets" / args.arch, asset)
    for name in ("image", "qemu"):
        path = Path(asset[name])
        if baseline.sha256(path) != asset[f"{name}_sha256"]:
            parser.error(f"frozen {name} checksum differs at {path}")
    os.environ["QEMU_BIN_DIR"] = str(Path(asset["qemu"]).parent)
    output.mkdir()
    (output / "assets").symlink_to(source / "assets", target_is_directory=True)
    manifest = dict(saved, affinity_mode="qmp-vcpu", requested_node=args.node,
                    measurement="cagent", official_workload=False, official_cagent=True,
                    guest_command="cd /glibc && /bin/bash ./cagent_testcode.sh")
    baseline.write_json(output / "manifest.json", manifest)
    # The shared launcher boots a snapshot and captures the guest command exit.
    # Apply the CAgent judge to its console in place of the BuildStorm judge.
    run = baseline.run_round(output, manifest, args.arch, 1, 600)
    console = (output / f"{args.arch}-1/console.log").read_text(errors="replace")
    cases, complete = score(console)
    baseline.write_json(output / "judge.json", cases)
    passed = sum(case["pass"] for case in cases)
    result = dict(arch=args.arch, commit=saved["commit"], runner_ok=run["ok"],
                  complete=complete, passed=passed, total=len(cases),
                  score=round(sum(case["score"] for case in cases), 2))
    baseline.write_json(output / "summary.json", result)
    print(json.dumps(result))
    return 0 if run["ok"] and complete and passed == len(cases) else 1


if __name__ == "__main__":
    raise SystemExit(main())
