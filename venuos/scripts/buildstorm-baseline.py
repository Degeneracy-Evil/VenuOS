#!/usr/bin/env python3
"""Freeze selected boot assets and run serial rounds, optionally per architecture."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import selectors
import shlex
import shutil
import statistics
import subprocess
import tempfile
import time


ROOT = Path(__file__).resolve().parents[2]
TARGETS = {
    "rv64": ("riscv64gc-unknown-none-elf", 8, "riscv64"),
    "la64": ("loongarch64-unknown-none-softfloat", 12, "loongarch64"),
}
COMPILE = re.compile(r"BUILDSTORM_COMPILE mode=multi ok=true elapsed_s=([0-9.]+) cores=(\d+) bytes=(\d+)")
EXIT = re.compile(r"(?:^|[\r\n])BUILDSTORM_SCRIPT_EXIT=(\d+)(?:[\r\n]|$)")


def write_json(path, value):
    temporary = path.with_suffix(".tmp")
    temporary.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n")
    temporary.replace(path)


def write_reports(output, reports):
    write_json(output / "rounds.json", reports)
    fields = ("arch", "round", "ok", "elapsed_s", "wall_s", "rss_peak", "mean_cpu_percent", "script_exit", "timeout")
    rows = ["\t".join(fields)]
    rows.extend("\t".join(str(report.get(field, "")) for field in fields) for report in reports)
    temporary = output / "summary.tsv.tmp"
    temporary.write_text("\n".join(rows) + "\n")
    temporary.replace(output / "summary.tsv")


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def cpu_pools():
    allowed = sorted(os.sched_getaffinity(0))
    cores = {}
    for cpu in allowed:
        topology = Path(f"/sys/devices/system/cpu/cpu{cpu}/topology")
        key = tuple((topology / field).read_text().strip()
                    for field in ("physical_package_id", "core_id"))
        cores.setdefault(key, []).append(cpu)
    reserved = sorted(cpu for siblings in list(cores.values())[:16] for cpu in siblings)
    return reserved, sorted(set(allowed) - set(reserved))


def verify_kernel_files(directory, asset):
    for name, expected in asset["kernel_sha256"].items():
        if sha256(directory / name) != expected:
            raise ValueError(f"frozen artifact checksum mismatch: {directory / name}")
    if asset.get("symbol_archive_verified"):
        verify_symbol_archive(directory)


def verify_symbol_archive(directory):
    """Check actual newc payloads, including concatenated legacy archives."""
    archive = (directory / "starryos.initramfs.cpio").read_bytes()
    offset, symbols, finished = 0, {}, False
    while offset < len(archive):
        while offset < len(archive) and archive[offset] == 0:
            offset += 1
        if offset == len(archive):
            break
        header = archive[offset:offset + 110]
        if len(header) != 110 or header[:6] != b"070701":
            raise ValueError("invalid uncompressed newc symbol archive")
        size, name_size = int(header[54:62], 16), int(header[94:102], 16)
        name_end = offset + 110 + name_size
        body = (name_end + 3) & ~3
        end = body + size
        if name_size < 1 or end > len(archive) or archive[name_end - 1] != 0:
            raise ValueError("truncated newc symbol archive")
        name = archive[offset + 110:name_end - 1].decode("utf-8")
        finished = name == "TRAILER!!!"
        if name not in (".", "symbols", "TRAILER!!!"):
            if name not in ("symbols/kernel.axbt", "symbols/kernel.axks") or name in symbols:
                raise ValueError(f"unexpected or repeated symbol archive entry: {name}")
            symbols[name] = hashlib.sha256(archive[body:end]).hexdigest()
        offset = (end + 3) & ~3
    expected = {f"symbols/kernel.{suffix}": sha256(directory / f"starryos.{suffix}")
                for suffix in ("axbt", "axks")}
    if not finished or symbols != expected:
        raise ValueError("initramfs symbols do not match the frozen AXBT/AXKS sidecars")


def pack_symbol_archive(directory):
    # `starry build` refreshes sidecars, but only runners refresh the old cpio.
    # Always derive this boot input from the four just-frozen kernel artifacts.
    directory = directory.resolve()
    with tempfile.TemporaryDirectory(prefix="buildstorm-symbols-") as temporary:
        stage = Path(temporary)
        (stage / "symbols").mkdir()
        for suffix in ("axbt", "axks"):
            shutil.copy2(directory / f"starryos.{suffix}", stage / f"symbols/kernel.{suffix}")
        subprocess.run([
            "bash", "-c", '. ./venuos/env.sh; cargo xtask image pack-initramfs "$@"',
            "buildstorm-symbols", str(stage), str(directory / "starryos.initramfs.cpio"),
        ], cwd=ROOT, check=True)
    verify_symbol_archive(directory)


def freeze(output, arches, pin_vcpus=False, node=None, frozen_from=None):
    manifest = {
        "commit": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "started": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "affinity_mode": "qmp-vcpu" if pin_vcpus else "process-pool",
        "requested_node": node, "assets": {},
    }
    if not pin_vcpus:
        manifest.update(baseline_cpus=cpu_pools()[0], tool_cpus=cpu_pools()[1])
    if frozen_from is not None:
        source = json.loads((frozen_from / "manifest.json").read_text())
        manifest.update(commit=source["commit"], frozen_from=str(frozen_from))
        for arch in arches:
            asset = source["assets"][arch]
            verify_kernel_files(frozen_from / "assets" / arch, asset)
            for path_key, hash_key in (("qemu", "qemu_sha256"), ("image", "image_sha256")):
                if sha256(Path(asset[path_key])) != asset[hash_key]:
                    raise ValueError(f"frozen input checksum mismatch: {asset[path_key]}")
            shutil.copytree(frozen_from / "assets" / arch, output / "assets" / arch)
            verify_kernel_files(output / "assets" / arch, asset)
            manifest["assets"][arch] = asset
        write_json(output / "manifest.json", manifest)
        return manifest
    for arch in arches:
        target, smp, qemu_arch = TARGETS[arch]
        frozen = output / "assets" / arch
        frozen.mkdir(parents=True)
        release = ROOT / "target" / target / "release"
        for name in ("starryos", "starryos.bin", "starryos.axbt", "starryos.axks"):
            shutil.copy2(release / name, frozen / name)
        pack_symbol_archive(frozen)
        qemu_dir = Path(
            os.environ.get("QEMU_BIN_DIR") or (Path.home() / "opt/qemu-10.0.2-stlbps/bin")
        )
        qemu = qemu_dir / f"qemu-system-{qemu_arch}"
        image = Path.home() / f"sdcard-{'rv' if arch == 'rv64' else 'la'}-pub.img"
        if arch == "la64":
            boot = frozen / "esp/EFI/BOOT"
            boot.mkdir(parents=True)
            shutil.copy2(frozen / "starryos.bin", boot / "BOOTLOONGARCH64.EFI")
            shutil.copy2(release / "starryos.vars.fd", frozen / "vars-template.fd")
            shutil.copy2("/tmp/ostool/ovmf/loongarch64/code.fd", frozen / "code.fd")
        files = {str(p.relative_to(frozen)): sha256(p) for p in frozen.rglob("*") if p.is_file()}
        manifest["assets"][arch] = {
            "symbol_archive_verified": True,
            "kernel_sha256": files, "qemu": str(qemu), "qemu_sha256": sha256(qemu),
            "qemu_version": subprocess.check_output([str(qemu), "--version"], text=True).splitlines()[0],
            "image": str(image), "image_sha256": sha256(image), "smp": smp, "memory": "8G",
        }
    write_json(output / "manifest.json", manifest)
    patch = subprocess.check_output(["git", "diff", "--binary"], cwd=ROOT)
    (output / "working-tree.patch").write_bytes(patch)
    return manifest


def sample(pid, start, previous):
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    ticks = int(fields[11]) + int(fields[12])
    now = time.monotonic()
    cpu = 0 if previous is None else 100 * (ticks - previous[1]) / os.sysconf("SC_CLK_TCK") / (now - previous[0])
    io = dict(line.split(": ") for line in Path(f"/proc/{pid}/io").read_text().splitlines())
    row = [now - start, cpu, int(fields[21]) * os.sysconf("SC_PAGE_SIZE"),
           int(io["read_bytes"]), int(io["write_bytes"]), *os.getloadavg()]
    return row, (now, ticks)


def run_round(output, manifest, arch, number, timeout, *, qemu_command=None):
    """Run one judged workload, optionally using a caller's direct boot command."""
    directory = output / f"{arch}-{number}"
    directory.mkdir()
    frozen = output / "assets" / arch
    env = os.environ.copy()
    if arch == "la64" and qemu_command is None:
        shutil.copy2(frozen / "vars-template.fd", directory / "vars.fd")
        shutil.copytree(frozen / "esp", directory / "esp")
        env.update(STARRY_ESP=str(directory / "esp"), STARRY_VARS=str(directory / "vars.fd"),
                   OVMF_CODE=str(frozen / "code.fd"))
    if qemu_command is None:
        command = [str(ROOT / "venuos/scripts/run-qemu.sh"), "--arch", arch,
                   "--image", manifest["assets"][arch]["image"], "--kernel-bin", str(frozen / "starryos.bin"),
                   "--initrd", str(frozen / "starryos.initramfs.cpio"), "--dry-run"]
        qemu = shlex.split(subprocess.check_output(command, cwd=ROOT, env=env, text=True))
    else:
        qemu = list(qemu_command)
    qemu[0] = manifest["assets"][arch]["qemu"]
    qemu.extend(manifest.get("qemu_extra_args", []))
    pinned = manifest.get("affinity_mode") == "qmp-vcpu"
    affinity_report = directory / "affinity.json"
    if pinned:
        prefix = ["python3", str(ROOT / "venuos/scripts/qemu_pinning.py"),
                  "--vcpus", str(TARGETS[arch][1]), "--report", str(affinity_report)]
        if manifest.get("exclude_cpus"):
            prefix += ["--exclude-cpus", str(manifest["exclude_cpus"])]
        if manifest["requested_node"] is not None:
            prefix += ["--node", str(manifest["requested_node"])]
        qemu = [*prefix, "--", *qemu]
    else:
        qemu = ["taskset", "--cpu-list", ",".join(map(str, manifest["baseline_cpus"])), *qemu]
    (directory / "cmd.txt").write_text(shlex.join(qemu) + "\n")
    guest = manifest.get("guest_command", "sh /glibc/buildstorm_testcode.sh")
    guest += "; echo BUILDSTORM_SCRIPT_EXIT=$?\n"
    (directory / "guest-command.txt").write_text(guest)
    start = time.monotonic()
    tail = ""
    sent = False
    previous = None
    rows = []
    timed_out = False
    result = None
    phases = {}
    with (directory / "console.log").open("wb", buffering=0) as console, \
            (directory / "host.tsv").open("w", buffering=1) as host:
        monitor_affinity = os.sched_getaffinity(0)
        host.write("elapsed_s\tcpu_percent\trss_bytes\tread_bytes\twrite_bytes\tload1\tload5\tload15\n")
        process = subprocess.Popen(qemu, cwd=ROOT, env=env, stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        sampled_pid = process.pid
        status = {"state": "starting" if pinned else "running", "arch": arch, "round": number,
                  "directory": str(directory)}
        status["launcher_pid" if pinned else "qemu_pid"] = process.pid
        write_json(output / "status.json", status)
        selector = selectors.DefaultSelector()
        selector.register(process.stdout, selectors.EVENT_READ)
        try:
            while process.poll() is None:
                for key, _ in selector.select(timeout=1):
                    chunk = os.read(key.fileobj.fileno(), 65536)
                    if not chunk:
                        selector.unregister(key.fileobj)
                        continue
                    console.write(chunk)
                    tail = (tail + chunk.decode(errors="replace"))[-262144:]
                    for phase, pattern in (("plugin_install_s", r"QPerf arguments:"),
                                           ("compile_begin_s", r"(?m)^BUILDSTORM_BEGIN mode=multi\r?$"),
                                           ("compile_end_s", COMPILE)):
                        if phase not in phases and re.search(pattern, tail):
                            phases[phase] = time.monotonic() - start
                    if not sent and re.search(r"(?:^|[\r\n])(?:root@[^\r\n]*[#$]|#)\s*$", tail):
                        process.stdin.write(guest.encode())
                        process.stdin.flush()
                        sent = True
                    if EXIT.search(tail):
                        result = int(EXIT.search(tail).group(1))
                        break
                if result is not None:
                    break
                if time.monotonic() - start >= timeout:
                    timed_out = True
                    break
                if pinned and sampled_pid == process.pid and affinity_report.exists():
                    placement = json.loads(affinity_report.read_text())
                    sampled_pid = placement["qemu_pid"]
                    status.update(state="running", qemu_pid=sampled_pid,
                                  affinity_report=str(affinity_report))
                    os.sched_setaffinity(0, placement["emulator_cpus"])
                    write_json(output / "status.json", status)
                    previous = None
                if previous is None or time.monotonic() - previous[0] >= 1:
                    try:
                        row, previous = sample(sampled_pid, start, previous)
                        rows.append(row)
                        host.write("\t".join(map(str, row)) + "\n")
                    except (FileNotFoundError, ProcessLookupError):
                        pass
        finally:
            selector.close()
            if process.poll() is None:
                process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            process.stdin.close()
            process.stdout.close()
            os.sched_setaffinity(0, monitor_affinity)
    text = (directory / "console.log").read_text(errors="replace")
    matches = list(COMPILE.finditer(text))
    official = manifest.get("official_workload", True)
    ok = not timed_out and result == 0
    if official:
        ok = (ok and len(matches) == 1
              and "BUILDSTORM_TOOLCHAIN ok" in text and "BUILDSTORM_MINIBUILD ok" in text
              and int(matches[0][2]) == TARGETS[arch][1] and int(matches[0][3]) >= 500000)
    if pinned:
        placement = json.loads(affinity_report.read_text()) if affinity_report.exists() else {}
        ok = ok and placement.get("state") in ("pinned", "exited")
    if manifest.get("require_probe"):
        ok = ok and bool(re.search(r"(?m)^VENUOS_PROFILE_PASS [^\r\n]*\blost=0(?:\s|$)", text))
        # Runtime drops happen before BPF executes and cannot reach its LOST map.
        ok = ok and "No free KretprobeInstance" not in text
    report = {"arch": arch, "round": number, "ok": ok, "timeout": timed_out,
              "script_exit": result, "elapsed_s": float(matches[0][1]) if len(matches) == 1 else None,
              "wall_s": time.monotonic() - start, "rss_peak": max((r[2] for r in rows), default=0),
              "mean_cpu_percent": statistics.mean(r[1] for r in rows[1:]) if len(rows) > 1 else 0}
    report.update(measurement=manifest.get("measurement", "timing"), phases=phases)
    write_json(directory / "result.json", report)
    if official:
        judge = ROOT / "venuos/upstream/buildstorm/judge_buildstorm-glibc.py"
        with (directory / "judge.txt").open("w") as judged:
            subprocess.run(["python3", str(judge), str(directory / "console.log")], stdout=judged, stderr=subprocess.STDOUT, check=True)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--arch", choices=TARGETS, help="run one architecture in its own output directory")
    parser.add_argument("--pin-vcpus", action="store_true", help="pin each vCPU and reserve SMT siblings")
    parser.add_argument("--node", type=int, help="host NUMA node for pinned vCPUs and emulator threads")
    parser.add_argument("--frozen-from", type=Path,
                        help="reuse and verify kernel/QEMU/image hashes from an earlier batch")
    parser.add_argument("--timeout", type=int, default=10800)
    args = parser.parse_args()
    if args.rounds < 1 or args.timeout < 1:
        parser.error("rounds and timeout must be positive")
    if args.pin_vcpus and args.arch is None:
        parser.error("--pin-vcpus requires --arch; parallel architectures use separate output directories")
    if args.node is not None and not args.pin_vcpus:
        parser.error("--node requires --pin-vcpus")
    arches = [args.arch] if args.arch else list(TARGETS)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    if (output / "manifest.json").exists():
        parser.error("output already contains a frozen run; choose a new directory")
    (output / "supervisor.pid").write_text(str(os.getpid()) + "\n")
    write_json(output / "status.json", {"state": "freezing", "pid": os.getpid()})
    try:
        manifest = freeze(output, arches, args.pin_vcpus, args.node,
                          args.frozen_from.resolve() if args.frozen_from else None)
    except Exception as error:
        write_json(output / "status.json", {"state": "failed", "stage": "freeze", "error": str(error)})
        raise
    reports = []
    for number in range(1, args.rounds + 1):
        for arch in arches:
            try:
                report = run_round(output, manifest, arch, number, args.timeout)
            except Exception as error:
                write_json(output / "status.json", {"state": "failed", "arch": arch,
                                                    "round": number, "error": str(error)})
                raise
            reports.append(report)
            write_reports(output, reports)
            print(json.dumps(report), flush=True)
            if not report["ok"]:
                write_json(output / "status.json", {"state": "failed", "result": report})
                return 1
    summary = {arch: {"median_s": statistics.median(r["elapsed_s"] for r in reports if r["arch"] == arch),
                      "rounds": [r for r in reports if r["arch"] == arch]} for arch in arches}
    write_json(output / "summary.json", summary)
    write_json(output / "status.json", {"state": "complete", "summary": summary})
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
