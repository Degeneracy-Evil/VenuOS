#!/usr/bin/env python3
"""复跑冻结内核的 RV64 回环 A/B、外部网卡 ABI 和两架构原版 CAgent。"""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys

from guest import HERE, ROOT, base, external, install, prepare_abi
from results import VARIANTS, read, timed, options


def source_patch():
    patch = subprocess.check_output(["git", "diff", "--binary", "HEAD"], cwd=ROOT)
    new_files = subprocess.check_output(
        [
            "git",
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            "net/ax-net",
            "os/StarryOS/kernel",
        ],
        cwd=ROOT,
    )
    for name in os.fsdecode(new_files).split("\0"):
        if name:
            diff = subprocess.run(
                ["git", "diff", "--no-index", "--binary", "--", "/dev/null", name],
                cwd=ROOT,
                capture_output=True,
            )
            if diff.returncode != 1:
                raise ValueError(f"missing diff for new source file {name}")
            patch += diff.stdout
    return patch


def freeze(args):
    stage = args.output.resolve()
    stage.mkdir()
    patch = source_patch()
    revision = subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True
    ).strip()
    config = stage / "build.toml"
    shutil.copyfile(args.config, config)
    os.environ["CARGO_TARGET_DIR"] = str(ROOT / "target")
    subprocess.run(
        ["cargo", "xtask", "starry", "build", "--config", config], cwd=ROOT, check=True
    )
    if args.arch == "la64":
        release = ROOT / "target" / base.TARGETS["la64"][0] / "release"
        subprocess.run(
            [
                "rust-objcopy",
                "--strip-all",
                "-O",
                "binary",
                release / "starryos",
                release / "starryos.bin",
            ],
            check=True,
        )
        shutil.copyfile(args.vars_template, release / "starryos.vars.fd")
    manifest = base.freeze(stage, [args.arch], pin_vcpus=True, node=args.node)
    if args.arch == "la64":
        expected = base.sha256(args.vars_template)
        frozen_vars = stage / "assets/la64/vars-template.fd"
        if base.sha256(frozen_vars) != expected:
            raise ValueError("frozen UEFI variables differ from the requested template")
    if patch != source_patch() or revision != manifest["commit"]:
        raise ValueError("kernel source changed during freeze")
    snapshot = stage / "working-tree.patch"
    snapshot.write_bytes(patch)
    manifest["source_patch_sha256"] = base.sha256(snapshot)
    manifest["kernel_kind"] = "starry"
    base.write_json(stage / "manifest.json", manifest)


def check_stages(stages):
    signatures = {}
    kernels = {}
    for stage_name, stage in stages.items():
        arch = stage_name.rsplit("-", 1)[1]
        manifest = read(stage / "manifest.json")
        asset = manifest["assets"][arch]
        base.verify_kernel_files(stage / "assets" / arch, asset)
        for name in ("qemu", "image"):
            if base.sha256(Path(asset[name])) != asset[name + "_sha256"]:
                raise ValueError(f"{stage_name} {name} checksum changed")
        kernels[stage_name] = asset["kernel_sha256"]["starryos.bin"]
        source = manifest.get("source_patch_sha256")
        if source is None:
            # The original queued study wrote the source fingerprint beside its manifest.
            source = read(stage / "ready")["source"]
        signatures[stage_name] = (
            manifest["commit"],
            source,
            asset["qemu_sha256"],
            asset["image_sha256"],
            asset["smp"],
            asset["memory"],
        )
    if signatures["control-rv64"] != signatures["candidate-rv64"]:
        raise ValueError(
            "RV64 control and candidate require the same source commit, emulator, image and topology"
        )
    if signatures["candidate-la64"][:2] != signatures["candidate-rv64"][:2]:
        raise ValueError("LA64 and RV64 candidates were frozen from different sources")
    if kernels["control-rv64"] == kernels["candidate-rv64"]:
        raise ValueError("identical A/B kernels")


def boot(stage, trial_dir, disk, digest, command, node):
    trial_dir.mkdir()
    (trial_dir / "assets").symlink_to(stage / "assets", target_is_directory=True)
    manifest = read(stage / "manifest.json")
    asset = manifest["assets"]["rv64"]
    os.environ["QEMU_BIN_DIR"] = str(Path(asset["qemu"]).parent)
    asset.update(image=str(disk), image_sha256=digest)
    manifest.update(
        affinity_mode="qmp-vcpu",
        requested_node=node,
        official_workload=False,
        measurement="loopback TCP",
        guest_command=command,
    )
    base.write_json(trial_dir / "manifest.json", manifest)
    result = base.run_round(trial_dir, manifest, "rv64", 1, 160)
    if not result["ok"]:
        raise ValueError(f"guest did not finish: {trial_dir}")


def run(args):
    output = args.output.resolve()
    stages = {
        "control-rv64": args.control.resolve(),
        "candidate-rv64": args.candidate.resolve(),
        "candidate-la64": args.la.resolve(),
    }
    check_stages(stages)
    output.mkdir()
    for stage_name, stage_dir in stages.items():
        (output / stage_name).symlink_to(stage_dir, target_is_directory=True)
    probe_dir = output / "probes"
    probe_dir.mkdir()
    # A separate translation-unit filename preserves the original ELF file metadata.
    (probe_dir / "stream.c").symlink_to(HERE / "probe.c")
    flags = [
        "riscv64-linux-musl-gcc",
        "-static",
        "-fno-pie",
        "-no-pie",
        "-O2",
        "-std=c11",
        "-Wall",
        "-Wextra",
        "-Werror",
    ]
    for binary, source, extra in (
        ("loopback-probe", HERE / "probe.c", []),
        ("loopback-stream", probe_dir / "stream.c", ["-DLARGE_STREAM"]),
        ("loopback-tcp-info", HERE / "tcp-info.c", []),
    ):
        subprocess.run([*flags, *extra, source, "-o", probe_dir / binary], check=True)
    names = ["loopback-probe", "loopback-stream", "loopback-tcp-info"]
    base.write_json(
        probe_dir / "sha256.json",
        {name: base.sha256(probe_dir / name) for name in names},
    )
    disk = install(stages["control-rv64"], probe_dir, names)
    digest = base.sha256(disk)
    for pair_number, order in enumerate((VARIANTS, VARIANTS[::-1], VARIANTS), 1):
        for variant in order:
            trial_dir = output / f"pair{pair_number}-{variant}"
            boot(
                stages[variant + "-rv64"],
                trial_dir,
                disk,
                digest,
                "/loopback-probe && /loopback-stream",
                args.node,
            )
            timed(trial_dir)
    for variant in VARIANTS:
        trial_dir = output / f"tcp-info-{variant}"
        boot(
            stages[variant + "-rv64"],
            trial_dir,
            disk,
            digest,
            "/loopback-tcp-info",
            args.node,
        )
        options(trial_dir, False)
    for arch in ("rv64", "la64"):
        trial_dir = output / f"cagent-{arch}"
        subprocess.run(
            [
                sys.executable,
                ROOT / "venuos/scripts/run-cagent.py",
                stages[f"candidate-{arch}"],
                trial_dir,
                "--arch",
                arch,
                "--node",
                str(args.node),
            ],
            check=False,
        )
        if not (trial_dir / "summary.json").is_file():
            raise ValueError(f"CAgent {arch} did not produce judge output")
    regression_dir = output / "regression"
    regression_dir.mkdir()
    names = prepare_abi(ROOT, regression_dir)
    disk = install(stages["control-rv64"], regression_dir, names)
    digest = base.sha256(disk)
    for variant in VARIANTS:
        external(
            stages[variant + "-rv64"], regression_dir / variant, disk, digest, args.node
        )


if __name__ == "__main__":
    help_text = """从含候选代码的检出运行，先 source venuos/env.sh 并选定比赛 QEMU_BIN_DIR。
freeze 用竞赛 TOML 一次构建并冻结一个内核。RV64 先冻结基线、再冻结只增加网络 feature 的候选；
LA64 使用本架构竞赛 TOML 加同一 feature。run 接受这三份冻结目录和全新的输出目录。
随后运行 checks.sh OUTPUT/regression PARENT_REF，再运行 results.py OUTPUT --regression OUTPUT/regression --output results.json。"""
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog=help_text,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    subcommands = parser.add_subparsers(dest="command", required=True)
    freeze_parser = subcommands.add_parser("freeze")
    freeze_parser.add_argument("arch", choices=("rv64", "la64"))
    freeze_parser.add_argument("config", type=Path)
    freeze_parser.add_argument("output", type=Path)
    freeze_parser.add_argument(
        "--vars-template",
        type=Path,
        default=Path("/tmp/ostool/ovmf/loongarch64/vars.fd"),
    )
    run_parser = subcommands.add_parser(
        "run", help="run CONTROL_RV64 CANDIDATE_RV64 CANDIDATE_LA64 NEW_OUTPUT"
    )
    for name in ("control", "candidate", "la", "output"):
        run_parser.add_argument(name, type=Path)
    for command in (freeze_parser, run_parser):
        command.add_argument("--node", type=int, required=True)
    args = parser.parse_args()
    for variable in tuple(os.environ):
        if variable.lower().endswith("_proxy") or variable == "CARGO_HTTP_PROXY":
            del os.environ[variable]
    os.environ.update(NO_PROXY="*", no_proxy="*")
    if args.command == "freeze":
        freeze(args)
    else:
        run(args)
