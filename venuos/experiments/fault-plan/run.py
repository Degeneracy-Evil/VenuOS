"""Run one RV64 fault-plan timing or diagnostic boot on pinned physical cores."""
import argparse
import ctypes
import ctypes.util
import json
import os
from pathlib import Path
import re
import selectors
import shlex
import signal
import subprocess
import time

ROOT = Path(__file__).resolve().parents[3]
SCRIPTS = ROOT / "venuos/scripts"
PROMPT = re.compile(rb"(?:^|[\r\n])(?:root@[^\r\n]*[#$]|#)\s*$")
EXIT = re.compile(rb"(?:^|[\r\n])FAULT_PLAN_EXIT=(\d+)[\r\n]")
ROW = re.compile(r"FAULT_PLAN n=([18]) round=(\d+) ns=(\d+) pgfault=(\d+) sum=(\d+)")


def bind(cpus, node):
    allowed = set()
    for group in cpus.split(","):
        bounds = [int(value) for value in group.split("-")]
        assert 1 <= len(bounds) <= 2 and 0 <= bounds[0] <= bounds[-1]
        allowed.update(range(bounds[0], bounds[-1] + 1))
    assert allowed <= os.sched_getaffinity(0)
    assert all(Path(f"/sys/devices/system/cpu/cpu{cpu}/node{node}").exists() for cpu in allowed)
    os.sched_setaffinity(0, allowed)
    bits = 8 * ctypes.sizeof(ctypes.c_ulong)
    assert 0 <= node < bits
    numa = ctypes.CDLL(ctypes.util.find_library("numa"), use_errno=True)
    mask = ctypes.c_ulong(1 << node)
    if numa.set_mempolicy(2, ctypes.byref(mask), ctypes.c_ulong(bits)):
        raise OSError(ctypes.get_errno(), "set_mempolicy(MPOL_BIND)")
    mode, observed = ctypes.c_int(), ctypes.c_ulong()
    if numa.get_mempolicy(ctypes.byref(mode), ctypes.byref(observed), ctypes.c_ulong(bits), None, 0):
        raise OSError(ctypes.get_errno(), "get_mempolicy")
    assert mode.value == 2 and observed.value == mask.value


def collect(command, directory, profile):
    seconds = 180
    guest = "/fault-plan profile" if profile else "/fault-plan timing"
    with (directory / "console.log").open("wb", buffering=0) as log:
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=subprocess.STDOUT, start_new_session=True, bufsize=0)
        try:
            deadline = time.monotonic() + seconds
            tail = b""
            sent = False
            with selectors.DefaultSelector() as selector:
                selector.register(process.stdout, selectors.EVENT_READ)
                while time.monotonic() < deadline:
                    if not selector.select(1):
                        continue
                    chunk = os.read(process.stdout.fileno(), 65536)
                    if not chunk:
                        break
                    log.write(chunk)
                    tail = (tail + chunk)[-8192:]
                    if not sent and PROMPT.search(tail):
                        process.stdin.write(f"{guest}; echo FAULT_PLAN_EXIT=$?\n".encode())
                        sent = True
                    if EXIT.search(tail):
                        break
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
            process.stdout.close()
            process.stdin.close()


def check(directory, profile, node):
    lines = (directory / "console.log").read_text(errors="replace").splitlines()
    assert lines.count("FAULT_PLAN_PASS") == 1 and lines.count("FAULT_PLAN_EXIT=0") == 1
    rows = [tuple(map(int, match.groups())) for line in lines if (match := ROW.fullmatch(line))]
    expected = [(n, r) for r in range(2 if profile else 3)
                for n in ((1, 8) if r % 2 == 0 else (8, 1))]
    assert [(n, r) for n, r, *_ in rows] == expected
    assert all(ns > 0 and faults >= 128 and total == 509256 for _, _, ns, faults, total in rows)
    plan_records = sum(line.startswith("hist plan_acquire ") for line in lines)
    assert plan_records == (len(rows) if profile else 0)
    placement = json.loads((directory / "placement.json").read_text())
    assert placement["node"] == node and len(set(placement["vcpu_cpus"])) == 12
    assert len(placement["emulator_cpus"]) == 1
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disk", type=Path, required=True)
    parser.add_argument("--kernel", type=Path, required=True, help="Starry raw .bin")
    parser.add_argument("--initrd", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--node", type=int, required=True)
    parser.add_argument("--cpus", help="restrict this boot to these node-local CPUs and bind its memory")
    parser.add_argument("--profile", action="store_true")
    args = parser.parse_args()
    if args.cpus:
        bind(args.cpus, args.node)
    directory = args.output.resolve()
    directory.mkdir(parents=True)
    dry = [SCRIPTS / "run-qemu.sh", "--arch", "rv64", "--image", args.disk.resolve(),
           "--kernel-bin", args.kernel.resolve(), "--initrd", args.initrd.resolve(),
           "--smp", "12", "--mem", "8G", "--dry-run"]
    qemu = shlex.split(subprocess.check_output(dry, text=True))
    qemu[qemu.index("-cpu") + 1] = "rv64,svvptc=on"
    command = ["python3", str(SCRIPTS / "qemu_pinning.py"), "--vcpus", "12",
               "--housekeeping", "1", "--node", str(args.node), "--report",
               str(directory / "placement.json"), "--", *qemu]
    (directory / "command.txt").write_text(shlex.join(command) + "\n")
    collect(command, directory, args.profile)
    print(check(directory, args.profile, args.node))


if __name__ == "__main__":
    main()
