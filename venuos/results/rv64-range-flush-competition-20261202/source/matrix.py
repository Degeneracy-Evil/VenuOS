"""Official RV64 range-flush screening and optional one-pair follow-up."""
import importlib
import json
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import tomllib

D = Path(__file__).resolve().parent
TREE = D / "source"
PIN = "5d2f5819f634a68df8f658a1ca77b293d1869251"
ARCH = "rv64"
ARMS = ("control", "candidate")
FEATURE = "starry-kernel/venuos-rv64-qemu-tcg-range-flush"
sys.path.insert(0, str(TREE / "venuos/scripts"))
base = importlib.import_module("buildstorm-baseline")


def read(path):
    return json.loads(path.read_text())


def preflight():
    configs = [tomllib.loads((D / (arm + ".toml")).read_text()) for arm in ARMS]
    assert FEATURE not in configs[0]["features"] and configs[1]["features"].count(FEATURE) == 1
    configs[1]["features"].remove(FEATURE)
    assert configs[0] == configs[1]
    ref = read(D.parents[1] / "frozen/manifest.json")["assets"][ARCH]
    bounds = read(D / "bounds.json")
    assert all(ref[k] == v for k,v in bounds["official_assets"].items())
    assert base.sha256(Path(bounds["bios"]["path"])) == bounds["bios"]["sha256"]
    for key in ("qemu", "image"):
        assert base.sha256(Path(ref[key])) == ref[key + "_sha256"]
    return ref


def freeze(arm):
    staging = Path(tempfile.mkdtemp(dir=D, prefix=arm + "-freeze-"))
    manifest = base.freeze(staging, [ARCH], pin_vcpus=True, node=1)
    manifest.update(kernel_kind="starry", build_config=str(D / (arm + ".toml")),
                    config_sha256=base.sha256(D / (arm + ".toml")))
    base.write_json(staging / "manifest.json", manifest)
    staging.rename(D / arm)


def verify(arm, ref):
    manifest = read(D / arm / "manifest.json")
    asset = manifest["assets"][ARCH]
    assert manifest["commit"] == PIN and manifest["config_sha256"] == base.sha256(D / (arm + ".toml"))
    for key in ("qemu", "image", "smp", "memory", "qemu_sha256", "image_sha256"):
        assert asset[key] == ref[key]
    base.verify_kernel_files(D / arm / "assets" / ARCH, asset)
    return manifest


def trial(arm, n, manifest, image_hash):
    dest = D / "micro" / f"{n}-{arm}"
    dest.mkdir(exist_ok=True, parents=True)
    image = D / "probe.img"
    guest = f"/bin/busybox taskset -c 0 /rv-range {n}"
    cached = dest / "checked.json"
    if cached.exists():
        previous = read(cached)
        assert previous["image_sha256"] == image_hash
        assert previous["kernel_sha256"] == manifest["assets"][ARCH]["kernel_sha256"]["starryos"]
        return previous
    # Pick up completed guest results after a host interruption between run and parsing.
    ready = sorted(x.parent.parent for x in dest.glob("attempt-*/rv64-1/result.json"))
    if ready:
        assert len(ready) == 1
        attempt = ready[0]
        saved = read(attempt / "manifest.json")
        assert saved["assets"][ARCH]["image_sha256"] == image_hash
        assert saved["assets"][ARCH]["kernel_sha256"] == manifest["assets"][ARCH]["kernel_sha256"]
        assert saved["guest_command"] == guest
        result = read(attempt / "rv64-1/result.json")
    else:
        attempt = Path(tempfile.mkdtemp(dir=dest, prefix="attempt-"))
        (attempt / "assets").symlink_to(D / arm / "assets", target_is_directory=True)
        m = json.loads(json.dumps(manifest))
        m["assets"][ARCH].update(image=str(image), image_sha256=image_hash)
        m.update(official_workload=False, guest_command=guest, measurement="resident-mprotect")
        base.write_json(attempt / "manifest.json", m)
        result = base.run_round(attempt, m, ARCH, 1, 500)
    assert result["ok"] and result["script_exit"] == 0, result
    log = (attempt / "rv64-1/console.log").read_text(errors="replace")
    assert log.splitlines().count("RANGE_PROBE_PASS") == 1
    rows = [json.loads(line.removeprefix("MICRO_RESULT ")) for line in log.splitlines() if line.startswith("MICRO_RESULT ")]
    geometry = {"protect_1page": (1024,4096), "protect_resident_64k": (1024,65536),
                "protect_resident_2m": (256,2097152), "protect_remote_2m": (256,2097152)}
    assert len(rows) == len(geometry) and {r["case"] for r in rows} == set(geometry)
    for r in rows:
        ops, size = geometry[r["case"]]
        assert (r["sample"], r["operations"], r["bytes"]) == (n, ops, ops * size)
        check = int(r["check"], 16)
        assert (check > 0 if r["case"] == "protect_remote_2m" else check == 9)
        assert r["ns"] > 0
    affinity = read(attempt / "rv64-1/affinity.json")
    assert affinity["node"] == 1 and len(set(affinity["vcpu_cpus"])) == 8
    assert f"file={image},snapshot=on" in (attempt / "rv64-1/cmd.txt").read_text()
    record = dict(arm=arm, pair=n, rows=rows, attempt=str(attempt), image_sha256=image_hash,
                  kernel_sha256=manifest["assets"][ARCH]["kernel_sha256"]["starryos"],
                  vcpu_cpus=affinity["vcpu_cpus"], emulator_cpus=affinity["emulator_cpus"])
    base.write_json(cached, record)
    return record


def official(arm):
    # Never repeat an interrupted official start. Reuse completed evidence if available.
    path = D / ("official-" + arm)
    report = path / "screen-result.json"
    if not report.exists():
        if not path.exists():
            subprocess.run([sys.executable, str(TREE / "venuos/scripts/run-frozen-buildstorm.py"),
                            str(D / arm), str(path), "--arch", ARCH, "--node", "1"], check=True)
        else:
            # The formal runner writes its result before its final post-run hash checks.
            completed = path / "rv64-1/result.json"
            judged = path / "rv64-1/judge.txt"
            if not (completed.is_file() and judged.is_file()):
                raise RuntimeError(f"Incomplete official attempt preserved in {path}; each arm gets one launch.")
            manifest = read(path / "manifest.json")
            asset = manifest["assets"][ARCH]
            assert manifest["frozen_input"]["manifest_sha256"] == base.sha256(D / arm / "manifest.json")
            assert base.sha256(path / "rootfs.img") == asset["image_sha256"]
            assert base.sha256(Path(asset["qemu"])) == asset["qemu_sha256"]
            base.verify_kernel_files(D / arm / "assets" / ARCH, asset)
            base.write_json(report, read(completed))
    result = read(report)
    assert result["ok"] and result["script_exit"] == 0 and result["elapsed_s"] > 0
    judge = json.loads((path / "rv64-1/judge.txt").read_text().splitlines()[-1])
    assert judge and all(x["pass"] == x["total"] for x in judge)
    placement = read(path / "rv64-1/affinity.json")
    return dict(elapsed_s=result["elapsed_s"], official_judge=judge, repetitions=1,
                vcpu_cpus=placement["vcpu_cpus"], emulator_cpus=placement["emulator_cpus"])


def run(allow_official=False):
    ref = preflight()
    manifests = {a: verify(a, ref) for a in ARMS}
    assert manifests["control"]["assets"][ARCH]["kernel_sha256"]["starryos.bin"] != manifests["candidate"]["assets"][ARCH]["kernel_sha256"]["starryos.bin"]
    rows = []
    pairs = []
    image_hash = base.sha256(D / "probe.img")
    for n, order in enumerate((ARMS, ARMS[::-1], ARMS), 1):
        by_arm = {}
        for arm in order:
            rec = trial(arm, n, manifests[arm], image_hash)
            if rows:
                assert all(rec[k] == rows[0][k] for k in ("vcpu_cpus", "emulator_cpus"))
            rows.append(rec)
            by_arm[arm] = {r["case"]: r["ns"] for r in rec["rows"]}
        pairs.append({k: by_arm["candidate"][k] / v for k, v in by_arm["control"].items()})
    assert base.sha256(D / "probe.img") == image_hash
    ratio = {k: statistics.median(p[k] for p in pairs) for k in pairs[0]}
    # This screens the local 16-page path. TLB occupancy, scheduling and
    # remaining per-leaf fences can dominate or mask the instruction saving.
    controls = ["protect_1page", "protect_resident_2m", "protect_remote_2m"]
    enough = ratio["protect_resident_64k"] <= 0.90 and all(ratio[k] <= 1.05 for k in controls)
    summary = dict(pin=PIN, paired_ratios=pairs, median_paired_ratios=ratio, rounds=rows,
                   gate=dict(target_64k_max=0.90, controls_max=1.05, eligible=enough),
                   scope=read(D / "bounds.json"))
    base.write_json(D / "micro-summary.json", summary)
    if not (D / "checks.done").is_file():
        return
    summary["verified"] = ["abi-control", "abi-candidate", "ktest", "paging", "clippy", "fmt", "seams"]
    if enough and (allow_official or all((D / ("official-" + a) / "screen-result.json").exists() for a in ARMS)):
        official_pair = {a: official(a) for a in ARMS}
        for arm in ARMS:
            assert all(official_pair[arm][k] == rows[0][k] for k in ("vcpu_cpus", "emulator_cpus"))
        summary["official_pair"] = official_pair
    base.write_json(D / "summary.json", summary)


if __name__ == "__main__":
    if sys.argv[1:] == ["preflight"]:
        preflight()
    elif len(sys.argv) == 3 and sys.argv[1] == "freeze" and sys.argv[2] in ARMS:
        freeze(sys.argv[2])
    elif sys.argv[1:] in (["run"], ["official"]):
        run(allow_official=sys.argv[1] == "official")
    else:
        raise SystemExit("expected preflight, freeze ARM, run, or official")
