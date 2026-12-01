#!/usr/bin/env python3
"""归档有界回环 ACK 的三对吞吐/延迟、六次官方 CAgent 和 ABI 检查。"""

import argparse
import gzip
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import statistics
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = Path(subprocess.check_output(["git", "-C", HERE, "rev-parse", "--show-toplevel"], text=True).strip())
sys.dont_write_bytecode = True
parser_path = ROOT / "venuos/experiments/loopback-tcp/results.py"
spec = importlib.util.spec_from_file_location("loopback_evidence", parser_path)
common = importlib.util.module_from_spec(spec)
spec.loader.exec_module(common)
read, require = common.read, common.check


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def phase(folder, role):
    lines, _, checksum = common.evidence(folder)
    require(lines.count("STARTUP_PHASE_OK") == 1, f"incomplete phase probe: {folder}")
    pattern = re.compile(r"STARTUP_STATE side=(active|passive) phase=(\S+) nodelay=([01]) ato_us=(\d+)")
    observations = []
    expected = {
        (side, phase_name, nodelay)
        for side in ("active", "passive")
        for phase_name in (
            "connected",
            "would-block",
            "peek-zero",
            "first-byte",
            "drained-eof",
            "peer-consumed" if side == "active" else "empty-eof",
        )
        for nodelay in (0, 1)
    }
    for line in lines:
        match = pattern.fullmatch(line)
        if match:
            side, state, option, delay = match.groups()
            nodelay = int(option)
            require((side, state, nodelay) in expected, f"unexpected phase observation: {line}")
            expected.remove((side, state, nodelay))
            steady = state in ("first-byte", "drained-eof")
            require(int(delay) == (10000 if role == "control" or steady else 0), line)
            observations.append(dict(side=side, phase=state, nodelay=nodelay, ato_us=int(delay)))
    require(not expected and observations == read(folder / "phase.json"), "incomplete phase agreement")
    return dict(console_sha256=checksum, observations=observations)


def cargo(checks):
    require((checks / "verified").is_file(), "waiting for completion of Clippy and std checks")
    feature = "venuos-loopback-startup-ack"
    clippy_log = checks / "clippy.log"
    std_log = checks / "unit.log"
    clippy = clippy_log.read_text(errors="replace").splitlines()
    unit = std_log.read_text(errors="replace").splitlines()
    profiles = []
    for arch, target in (
        ("rv64", "riscv64gc-unknown-none-elf"),
        ("la64", "loongarch64-unknown-none-softfloat"),
    ):
        marker = f"ok: ax-net (configuration: loopback-startup-ack-{arch}, features: {feature}, target: {target})"
        require(marker in clippy, f"missing Clippy profile: {arch}")
        profiles.append(marker)
    cases = [
        "test tcp::tests::first_consumption_restores_the_smoltcp_ack_delay ... ok",
        "test tcp::tests::immediate_ack_requires_local_ipv4_endpoints_and_the_loopback_interface ... ok",
        "ok: ax-net",
        "all std tests passed",
    ]
    require(all(case in unit for case in cases), "incomplete std test evidence")
    result = dict(
        clippy=profiles, std=cases, clippy_log_sha256=digest(clippy_log), std_log_sha256=digest(std_log)
    )
    first_attempt = checks / "unit.log.firmware-fetch-first"
    if first_attempt.is_file():
        first = first_attempt.read_text(errors="replace").splitlines()
        result["prior_std_attempt"] = dict(
            log_sha256=digest(first_attempt),
            failed_packages=[line.removeprefix("failed: ") for line in first if line.startswith("failed: ")],
            terminated_by_sigterm=any("signal: 15, SIGTERM" in line for line in first),
        )
    return result


def collect(run):
    checks = cargo(run / "checks")
    comparison = read(run / "comparison.json")
    diagnostic_input = read(run / "abi/image.json")
    targets = {}
    for stage, arch in (("control-rv64", "rv64"), ("candidate-rv64", "rv64"), ("candidate-la64", "la64")):
        manifest = read(run / stage / "manifest.json")
        asset = manifest["assets"][arch]
        targets[stage] = {
            key: asset[key] for key in ("qemu_version", "qemu_sha256", "image_sha256", "smp", "memory")
        }
        targets[stage].update(
            commit=manifest["commit"], kernel_sha256=asset["kernel_sha256"]["starryos.bin"]
        )
    candidate_patch = (run / "source.patch").read_bytes()
    for arch in ("rv64", "la64"):
        identity = read(run / f"candidate-{arch}" / "ready")
        require(
            identity["patch"] == hashlib.sha256(candidate_patch).hexdigest()
            and identity["config"] == digest(run / f"candidate-{arch}.toml"),
            "candidate freeze differs from archived source or build settings",
        )
    require(
        targets["control-rv64"]["kernel_sha256"] != targets["candidate-rv64"]["kernel_sha256"],
        "identical RV64 A/B kernels",
    )

    def validate_input(folder, stage, image_hash):
        arch = stage.rsplit("-", 1)[1]
        asset = read(folder / "manifest.json")["assets"][arch]
        expected = targets[stage]
        require(
            asset["image_sha256"] == image_hash
            and asset["kernel_sha256"]["starryos.bin"] == expected["kernel_sha256"]
            and all(asset[key] == expected[key] for key in ("qemu_sha256", "smp", "memory")),
            f"input mismatch: {folder}",
        )

    placement = None
    pairs = []
    stages = common.VARIANTS
    for number, order in enumerate((stages, stages[::-1], stages), 1):
        pair = {}
        for role in order:
            folder = run / f"pair{number}-{role}"
            validate_input(folder, role + "-rv64", comparison["input"]["sha256"])
            affinity = read(folder / "rv64-1/affinity.json")
            cpus = {key: affinity[key] for key in ("node", "vcpu_cpus", "emulator_cpus", "reserved_cpus")}
            require(placement is None or placement == cpus, "timed guests had different CPU placements")
            placement = cpus
            pair[role] = common.timed(folder)
        pairs.append(pair)
    ratios = {
        group: statistics.median(
            pair["candidate"]["groups"][group]["median_total_ns"]
            / pair["control"]["groups"][group]["median_total_ns"]
            for pair in pairs
        )
        for group in pairs[0]["control"]["groups"]
    }
    limits = {"1461/0": 0.50, "1517/0": 0.50, "262144/0": 1.05}
    gate = all(ratios[group] <= limit for group, limit in limits.items())
    for size, runtime_ratio in comparison["default_ratios"].items():
        require(ratios[f"{size}/0"] == runtime_ratio, "recorded paired ratio differs from console")
    require(gate == comparison["performance_gate"], "recorded performance decision differs")

    phases, external = {}, {}
    for role in stages:
        phase_dir = run / "abi" / f"phase-{role}"
        external_dir = run / "abi" / f"external-{role}"
        for folder in (phase_dir, external_dir):
            validate_input(folder, role + "-rv64", diagnostic_input["disk_sha256"])
        phases[role] = phase(phase_dir, role)
        require((external_dir / "verified").is_file(), "external host peer did not complete")
        external[role] = common.options(external_dir, external=True)
        require(all(row["ato_us"] == 10000 for row in external[role]["options"]), "nonloopback ATO changed")
    suites = {}
    for arch in ("rv64", "la64"):
        suites[arch] = []
        for number in range(1, 4):
            folder = run / f"cagent-{arch}-{number}"
            stage = "candidate-" + arch
            validate_input(folder, stage, targets[stage]["image_sha256"])
            official = common.cagent(folder, arch)
            require(
                official["complete"] and official["script_exit"] == 0 and not official["timeout"],
                f"incomplete official run: {folder}",
            )
            suites[arch].append(official)

    bundle = HERE / "candidate.patch.gz"
    full_patch = gzip.decompress(bundle.read_bytes())
    require(full_patch.startswith(candidate_patch), "full patch differs from built candidate")
    require(
        digest(HERE / "phase.c") == digest(run / "phase.c")
        and digest(run / "phase") == diagnostic_input["phase_sha256"],
        "phase probe identity mismatch",
    )
    return dict(
        base_commit=(run / "source.ready").read_text().strip(),
        candidate_patch_sha256=hashlib.sha256(full_patch).hexdigest(),
        candidate_patch_gz_sha256=digest(bundle),
        phase_source_sha256=digest(HERE / "phase.c"),
        official_judge_sha256=digest(common.JUDGE),
        shared_parser_sha256=digest(parser_path),
        inputs=targets,
        timing_input=comparison["input"],
        diagnostic_input=diagnostic_input,
        placement=placement,
        group_key="bytes/TCP_NODELAY",
        raw_order="guest rounds 0 to 6",
        pairs=pairs,
        paired_median_complete_time_ratios=ratios,
        maximum_ratio=limits,
        performance_gate=gate,
        phases=phases,
        external=external,
        cargo=checks,
        cagent=suites,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path, help="完成的 loopback-startup 批次目录")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        report = collect(args.run.resolve())
    except (ValueError, OSError) as error:
        parser.exit(1, f"归档尚未就绪：{error}\n")
    temporary = args.output.with_suffix(args.output.suffix + ".tmp")
    temporary.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n")
    temporary.replace(args.output)
