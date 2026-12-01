#!/usr/bin/env python3
"""从完整 A/B、独立 ABI 验证和双架构官方 CAgent 输出生成结果。"""

import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import statistics
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = Path(
    subprocess.check_output(
        ["git", "-C", HERE, "rev-parse", "--show-toplevel"], text=True
    ).strip()
)
JUDGE = ROOT / "venuos/upstream/buildstorm/judge_cagent-glibc.py"
VARIANTS = ("control", "candidate")
SIZES = (1459, 1460, 1461, 1517, 4096, 262144)
ABI = (
    "syscall-test-tcp-info",
    "bugfix-tcp-half-close-shutdown",
    "bugfix-bug-tcp-nonblocking-connect-so-error",
    "syscall-test-socket-dataplane",
)
SAMPLE_FIELDS = (
    "round",
    "bytes",
    "nodelay",
    "first",
    "reads",
    "write_ns",
    "first_ns",
    "total_ns",
    "tail_ns",
)
med = statistics.median


def read(path):
    return json.loads(path.read_text())


def check(condition, message):
    if not condition:
        raise ValueError(message)


def evidence(folder, arch="rv64", require_zero=True):
    run = folder / f"{arch}-1"
    raw = (run / "console.log").read_bytes()
    report = read(run / "result.json")
    if require_zero:
        check(
            report["ok"] and report["script_exit"] == 0 and not report["timeout"],
            f"incomplete {folder}",
        )
    return (
        raw.decode(errors="replace").splitlines(),
        report,
        hashlib.sha256(raw).hexdigest(),
    )


def timed(folder):
    lines, _, digest = evidence(folder)
    groups = {}
    for prefix, sizes in (("LOOP", SIZES[:-1]), ("STREAM", SIZES[-1:])):
        check(
            lines.count(prefix + "_PROBE_OK") == 1,
            f"{folder}: missing byte verification",
        )
        pattern = (
            prefix + "_SAMPLE " + " ".join(field + r"=(\d+)" for field in SAMPLE_FIELDS)
        )
        rows = [
            dict(zip(SAMPLE_FIELDS, map(int, match.groups())))
            for line in lines
            if (match := re.fullmatch(pattern, line))
        ]
        for size in sizes:
            for nodelay in (0, 1):
                selected = sorted(
                    (
                        sample
                        for sample in rows
                        if (sample["bytes"], sample["nodelay"]) == (size, nodelay)
                    ),
                    key=lambda sample: sample["round"],
                )
                check(
                    [sample["round"] for sample in selected] == list(range(7)),
                    f"missing/duplicate {prefix} observations",
                )
                for sample in selected:
                    check(
                        0 < sample["first"] <= size
                        and sample["reads"] > 0
                        and sample["total_ns"] > 0
                        and sample["total_ns"]
                        == sample["first_ns"] + sample["tail_ns"],
                        "inconsistent byte/timing observation",
                    )
                groups[f"{size}/{nodelay}"] = dict(
                    raw={
                        field: [sample[field] for sample in selected]
                        for field in SAMPLE_FIELDS[3:]
                    },
                    median_total_ns=med(sample["total_ns"] for sample in selected),
                    median_MiB_s=med(
                        size * 1e9 / (1048576 * sample["total_ns"])
                        for sample in selected
                    ),
                )
        check(len(rows) == len(sizes) * 14, f"unexpected {prefix} samples")
    return dict(console_sha256=digest, groups=groups)


def options(folder, external):
    lines, _, digest = evidence(folder)
    prefix = "EXTERNAL_TCP" if external else "TCP_STATE"
    check(lines.count(prefix + "_OK") == 1, f"incomplete socket check {folder}")
    pattern = (
        r"EXTERNAL_TCP side=(?P<side>active|passive) ato=(?P<ato>\d+) nodelay=(?P<nodelay>[01])"
        if external
        else r"TCP_STATE side=(?P<side>active|passive) nodelay=(?P<nodelay>[01]) ato_us=(?P<ato>\d+)"
    )
    rows = []
    for line in lines:
        if match := re.fullmatch(pattern, line):
            rows.append(
                dict(
                    side=match["side"],
                    nodelay=int(match["nodelay"]),
                    ato_us=int(match["ato"]),
                )
            )
    check(
        len(rows) == 4
        and {(sample["side"], sample["nodelay"]) for sample in rows}
        == {(side, nodelay) for side in ("active", "passive") for nodelay in (0, 1)},
        f"missing socket options {folder}",
    )
    result = dict(console_sha256=digest, options=rows)
    if external:
        result["guest_cases"] = {
            case: lines.count(f"ACK_ABI_{index}_OK") == 1
            for index, case in enumerate(ABI)
        }
        check(
            all(result["guest_cases"].values()),
            f"incomplete external ABI suite {folder}",
        )
    return result


def cargo_checks(regression_dir):
    clippy = (
        (regression_dir / "clippy-detail.log").read_text(errors="replace").splitlines()
    )
    unit = (regression_dir / "unit-detail.log").read_text(errors="replace").splitlines()
    profiles = [
        line
        for line in clippy
        if line.startswith("ok: ax-net (configuration: loopback-immediate-ack-")
    ]
    check(
        all(
            any(
                f"-{arch}, features: venuos-loopback-immediate-ack, target: {target})"
                in line
                for line in profiles
            )
            for arch, target in (
                ("rv64", "riscv64gc-unknown-none-elf"),
                ("la64", "loongarch64-unknown-none-softfloat"),
            )
        ),
        "missing feature-enabled dual-architecture Clippy proof",
    )
    case = "test tcp::tests::immediate_ack_requires_local_ipv4_endpoints_and_the_loopback_interface ... ok"
    check(
        case in unit and "ok: ax-net" in unit and "all std tests passed" in unit,
        "missing std test evidence",
    )
    return dict(clippy=profiles, std=[case, "ok: ax-net", "all std tests passed"])


def cagent(folder, arch):
    lines, report, digest = evidence(folder, arch, False)
    spec = importlib.util.spec_from_file_location("official_cagent", JUDGE)
    judge = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(judge)
    start = "#### OS COMP TEST GROUP START cagent-glibc ####"
    end = "#### OS COMP TEST GROUP END cagent-glibc ####"
    complete = lines.count(start) == lines.count(end) == 1 and lines.index(
        start
    ) < lines.index(end)
    group = "\n".join(
        lines[lines.index(start) + 1 : lines.index(end)] if complete else lines
    )
    scored = json.loads(
        subprocess.check_output(["python3", JUDGE], input=group, text=True)
    )
    check(
        scored == read(folder / "judge.json"), f"official re-score differs for {arch}"
    )
    cases = []
    actual = re.findall(r"(?m)^testcase cagent (\S+) (pass|reject) (\d+)\s*$", group)
    check(
        len({row[0] for row in actual}) == len(actual), f"duplicate CAgent case {arch}"
    )
    records = {name: (status, int(elapsed_ms)) for name, status, elapsed_ms in actual}
    for row in scored:
        name = row["name"].removeprefix("cagent ")
        _, weight, limit = judge.TESTS[name]
        given = records.get(name)
        cases.append(
            dict(
                name=name,
                emitted=bool(given),
                status=given[0] if given else None,
                elapsed_ms=given[1] if given else None,
                passed=bool(row["pass"]),
                score=row["score"],
                base_weight=weight,
                max_score=round(weight * 1.1, 2),
                timeout_ms=limit,
            )
        )
    return dict(
        complete=complete and len(records) == len(cases),
        console_sha256=digest,
        script_exit=report["script_exit"],
        timeout=report["timeout"],
        cases=cases,
        passed=sum(case["passed"] for case in cases),
        total=len(cases),
        max_score_for_passed_cases=round(
            sum(case["max_score"] for case in cases if case["passed"]), 2
        ),
        timing_bonus=round(
            sum(
                case["score"] - case["base_weight"] for case in cases if case["passed"]
            ),
            2,
        ),
        score=round(sum(case["score"] for case in cases), 2),
        max_score=round(sum(case["max_score"] for case in cases), 2),
    )


def collect(study_dir, regression_dir):
    timing = []
    affinity = None
    stages = {}
    for label, arch in (
        ("control", "rv64"),
        ("candidate", "rv64"),
        ("candidate", "la64"),
    ):
        stage_name = f"{label}-{arch}"
        manifest = read(study_dir / stage_name / "manifest.json")
        asset = manifest["assets"][arch]
        stages[stage_name] = {
            field: asset[field]
            for field in (
                "image_sha256",
                "qemu_sha256",
                "qemu_version",
                "smp",
                "memory",
            )
        }
        stages[stage_name].update(
            commit=manifest["commit"],
            kernel_sha256=asset["kernel_sha256"]["starryos.bin"],
        )
    common = ("commit", "image_sha256", "qemu_sha256", "smp", "memory")
    check(
        all(
            stages["control-rv64"][field] == stages["candidate-rv64"][field]
            for field in common
        ),
        "RV64 A/B requires identical source, QEMU, official image and topology",
    )
    check(
        stages["control-rv64"]["kernel_sha256"]
        != stages["candidate-rv64"]["kernel_sha256"],
        "RV64 A/B executable hashes are identical",
    )

    def image_for(folder, stage_name):
        arch = stage_name.split("-")[-1]
        asset = read(folder / "manifest.json")["assets"][arch]
        check(
            asset["kernel_sha256"]["starryos.bin"]
            == stages[stage_name]["kernel_sha256"]
            and asset["qemu_sha256"] == stages[stage_name]["qemu_sha256"],
            f"incorrect kernel or QEMU at {folder}",
        )
        return asset["image_sha256"]

    measured_image = image_for(study_dir / "pair1-control", "control-rv64")
    for variant in VARIANTS:
        check(
            image_for(study_dir / f"tcp-info-{variant}", variant + "-rv64")
            == measured_image,
            "TCP_INFO disk mismatch",
        )
    check(
        image_for(regression_dir / "control", "control-rv64")
        == image_for(regression_dir / "candidate", "candidate-rv64"),
        "external ABI disk mismatch",
    )
    for arch in ("rv64", "la64"):
        check(
            image_for(study_dir / f"cagent-{arch}", "candidate-" + arch)
            == stages["candidate-" + arch]["image_sha256"],
            "CAgent must use the official disk",
        )
    for pair_number, order in enumerate((VARIANTS, VARIANTS[::-1], VARIANTS), 1):
        pair = {}
        for variant in order:
            folder = study_dir / f"pair{pair_number}-{variant}"
            check(
                image_for(folder, variant + "-rv64") == measured_image,
                "A/B probe disk mismatch",
            )
            pinning = read(folder / "rv64-1/affinity.json")
            placement = {
                field: pinning[field]
                for field in ("node", "vcpu_cpus", "emulator_cpus", "reserved_cpus")
            }
            check(
                affinity is None or affinity == placement, "A/B CPU placement differs"
            )
            affinity = placement
            pair[variant] = timed(folder)
        timing.append(pair)
    ratios = {
        field: med(
            pair["candidate"]["groups"][field]["median_total_ns"]
            / pair["control"]["groups"][field]["median_total_ns"]
            for pair in timing
        )
        for field in timing[0]["control"]["groups"]
    }
    gate = (
        ratios["1461/0"] <= 0.5
        and ratios["1517/0"] <= 0.5
        and ratios["262144/0"] <= 1.05
    )
    return dict(
        inputs=stages,
        source=read(study_dir / "source.json")
        if (study_dir / "source.json").exists()
        else None,
        guest_probe_image_sha256=measured_image,
        cpu_placement=affinity,
        key_format="bytes/TCP_NODELAY",
        raw_order="guest rounds 0 to 6",
        pairs=timing,
        paired_median_complete_time_ratios=ratios,
        performance_gate=gate,
        loopback={
            variant: options(study_dir / f"tcp-info-{variant}", False)
            for variant in VARIANTS
        },
        external={
            variant: options(regression_dir / variant, True) for variant in VARIANTS
        },
        cargo=cargo_checks(regression_dir),
        cagent={
            arch: cagent(study_dir / f"cagent-{arch}", arch)
            for arch in ("rv64", "la64")
        },
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument(
        "--regression",
        type=Path,
        required=True,
        help="目录中含 control、candidate、clippy-detail.log 和 unit-detail.log",
    )
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        data = collect(args.run, args.regression)
    except (OSError, ValueError) as error:
        parser.exit(1, f"归档所需证据缺失或不一致：{error}\n")
    temporary = args.output.with_suffix(args.output.suffix + ".tmp")
    temporary.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n")
    temporary.replace(args.output)
