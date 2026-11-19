"""Verify all timed runs against their original serial, frozen inputs and physical CPUs."""
import importlib
import json
from pathlib import Path
import statistics
import sys

folder = Path(__file__).resolve().parent
sys.path.insert(0, str(folder.parents[2] / "venuos/scripts"))
ab = importlib.import_module("buildstorm-ab")
base = ab.base


def read(path):
    return json.loads(path.read_text())


plan = read(folder / "timing-plan.json")
sources = plan["inputs"]
topology = set()
records = []
pairs = []
assert sources["control"]["build_config"]["sha256"] == sources["candidate"]["build_config"]["sha256"]
sizes = set()
for pair in plan["pairs"]:
    number = pair["pair"]
    expected_cpus = set(pair["physical_cpu_set"])
    assert not (expected_cpus & topology)
    topology.update(expected_cpus)
    placement = None
    results = {}
    for variant in pair["order"]:
        run = folder / f"timing-{number}-{variant}"
        raw = run / "la64-1"
        result = read(run / "result.json")
        status = read(run / "status.json")
        assert status["state"] == "complete" and status["result"] == result
        assert result["ok"] and result["script_exit"] == 0
        manifest = read(run / "manifest.json")
        assert manifest["commit"] == sources[variant]["commit"]
        assert manifest["assets"] == sources[variant]["assets"]
        assert manifest["measurement"] == "control"
        assert manifest["guest_command"] == "/bin/sh /glibc/buildstorm_testcode.sh"
        assert not manifest.get("qemu_extra_args")
        serial = (raw / "console.log").read_text(errors="replace")
        match = base.COMPILE.findall(serial)
        assert len(match) == 1 and base.EXIT.findall(serial) == ["0"]
        elapsed, cores, size = match[0]
        assert float(elapsed) == result["elapsed_s"] and cores == "12"
        sizes.add(size)
        pinning = read(raw / "affinity.json")
        assert pinning["state"] == "exited"
        assert set(pinning["reserved_cpus"]) == expected_cpus
        actual = {k: pinning[k] for k in ("node", "vcpu_cpus", "emulator_cpus", "reserved_cpus")}
        if placement is not None:
            assert actual == placement
        placement = actual
        results[variant] = float(elapsed)
        records.append(dict(variant=variant, result=result))
    pairs.append(100 * (results["candidate"] / results["control"] - 1))

assert len(sizes) == 1
summary = ab.summarize(records, 3)
summary.update(paired_change_percent=pairs, paired_median_change_percent=statistics.median(pairs))
assert summary == read(folder / "timing-comparison.json")
print("All six official timing records match raw serial and frozen inputs.")
print(f"All six outputs are {next(iter(sizes))} bytes. Three whole-core pools are disjoint.")
print(json.dumps(summary, indent=2))
