"""Re-score all recorded Linux CAgent runs from the original serial bytes."""
import gzip
import hashlib
import importlib
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "scripts"))
judge = importlib.import_module("run-cagent")


def load(path):
    return json.loads(path.read_text())


def require(condition, message):
    if not condition:
        raise ValueError(message)


def main():
    results = load(HERE / "results.json")
    completed = {"rv64": 0, "la64": 0}
    for run in results["runs"]:
        folder = HERE / run["raw"]
        raw = gzip.decompress((folder / "console.log.gz").read_bytes())
        require(hashlib.sha256(raw).hexdigest() == run["serial_sha256"], run["id"])
        console = raw.decode(errors="replace")
        cases, complete = judge.score(console)
        require(cases == load(folder / "judge.json"), "judge mismatch in " + run["id"])
        require(complete == run["entered_suite"], "group markers in " + run["id"])
        require(run["passed"] == sum(case["pass"] for case in cases), run["id"])
        require(run["score"] == round(sum(case["score"] for case in cases), 2), run["id"])
        asset = load(folder / "manifest.json")["assets"][run["arch"]]
        require(asset["kernel_sha256"] == results["architectures"][run["arch"]]["kernel"]["sha256"], run["id"])
        if complete:
            require(load(folder / "result.json")["ok"] and run["exit"] == 0, run["id"])
            completed[run["arch"]] += 1
    require(completed == {"rv64": 3, "la64": 3}, str(completed))
    print("Replayed six original CAgent suites and the LA64 pre-suite setup failure.")


if __name__ == "__main__":
    main()
