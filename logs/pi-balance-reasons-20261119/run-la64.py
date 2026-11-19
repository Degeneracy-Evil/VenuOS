from datetime import datetime
import importlib
import json
from pathlib import Path
import subprocess
import sys

output = Path(__file__).resolve().parent
root = output.parents[2]
previous = root / "venuos/logs/pi-balance-20261119"
sys.path.insert(0, str(root / "venuos/scripts"))
runner = importlib.import_module("buildstorm-fault-metrics")
base = runner.base
prepared = output / "prepared-la64"


def publish(name, **details):
    base.write_json(output / "supervisor-status.json", dict(
        state=name, updated=datetime.now().astimezone().isoformat(timespec="seconds"), **details,
    ))


def execute(name, script, args):
    command = ["python3", f"venuos/scripts/{script}.py", *map(str, args)]
    with (output / f"{name}.stdout").open("xb") as log:
        process = subprocess.Popen(command, cwd=root, stdin=subprocess.DEVNULL, stdout=log,
                                   stderr=subprocess.STDOUT)
        base.write_json(output / f"{name}-launch.json", dict(
            pid=process.pid, command=command,
            started=datetime.now().astimezone().isoformat(timespec="seconds"),
        ))
        publish(name, pid=process.pid)
        if process.wait():
            raise RuntimeError(f"{name} failed")


def read(path):
    return json.loads(path.read_text())


def recover(phase):
    folder = output / phase
    manifest = read(folder / "manifest.json")
    status = read(folder / "status.json")
    result = read(folder / "la64-1/result.json")
    assert status == dict(state="complete", result=result)
    assert result["ok"] and result["script_exit"] == 0
    asset = manifest["assets"]["la64"]
    prior = read(previous / phase / "manifest.json")
    for key in ("image_sha256", "qemu_sha256", "smp", "memory"):
        assert asset[key] == prior["assets"]["la64"][key], key
    assert manifest["pi_target"] == prior["pi_target"]
    assert manifest["fault_window"] == prior["fault_window"]
    affinity = read(folder / "la64-1/affinity.json")
    prior_affinity = read(previous / phase / "la64-1/affinity.json")
    for key in ("node", "vcpu_cpus", "emulator_cpus", "reserved_cpus"):
        assert affinity[key] == prior_affinity[key], key
    console = (folder / "la64-1/console.log").read_text(errors="replace")
    window = manifest["fault_window"]
    report = runner.recover(console, window.get("start_seconds", 0), window["duration_seconds"],
                            trigger_crate=window.get("trigger_crate"))
    runner.resolve_image_paths(report, asset["image"])
    assert report == read(folder / "fault-metrics.json")
    groups = [group for group in report["pi_balance"] if group["count"]]
    assert groups, "report did not observe a matched balance reason"
    stages = report["stages"]
    summary = dict(
        commit=manifest["commit"], result=result, offset_s=report["offset_s"],
        split_transfers=stages["pi_other_cpu_balance_split"],
        cross_cpu=stages["pi_selection_other_cpu"],
        ready_to_selected=stages["pi_runnable_to_selected"],
        paired_handoffs=stages["pi_handoff_to_claim"],
        delivery_unsplit=stages["pi_delivery_unsplit"],
        groups=groups,
    )
    base.write_json(output / f"{phase}-summary.json", summary)


def main():
    execute("prepare", "buildstorm-ab", [
        "--arch", "la64", "--control", previous / "prepared-la64",
        "--prepare-config", root / "venuos/configs/build-loongarch64-qemu-fault-metrics.toml",
        "--output", prepared,
    ])
    for phase, window in [
        ("la64-smoke", ["--smoke", "--start", "0", "--seconds", "12"]),
        ("la64-rdif-pcie", ["--trigger-crate", "rdif-pcie", "--seconds", "30"]),
    ]:
        execute(phase, "buildstorm-fault-metrics", [
            "--arch", "la64", "--prepared", prepared, "--output", output / phase,
            "--device", "64512", "--inode", "51658", *window,
        ])
        recover(phase)
    publish("complete")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        publish("failed", error=f"{type(error).__name__}: {error}")
        raise
