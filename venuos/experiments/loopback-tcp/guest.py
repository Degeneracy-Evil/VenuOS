"""Exercise frozen RV64 control/candidate TCP ABIs outside all timing windows."""

import concurrent.futures
import importlib
import json
from pathlib import Path
import shlex
import socket
import subprocess
import sys

from results import ABI as CASES

HERE = Path(__file__).resolve().parent
ROOT = Path(
    subprocess.check_output(
        ["git", "-C", HERE, "rev-parse", "--show-toplevel"], text=True
    ).strip()
)
sys.path.insert(0, str(ROOT / "venuos/scripts"))
base = importlib.import_module("buildstorm-baseline")


def prepare_abi(tree, result):
    inputs = {"remote-abi": HERE / "remote-abi.c"}
    suite = tree / "test-suit/starryos/qemu/system"
    for case in CASES:
        inputs[case] = suite / case / "src/main.c"
    for name, source in inputs.items():
        subprocess.run(
            [
                "riscv64-linux-musl-gcc",
                "-O2",
                "-static",
                "-fno-pie",
                "-no-pie",
                "-I",
                suite / "common",
                str(source),
                "-o",
                result / name,
            ],
            check=True,
        )
    return list(inputs)


def install(stage, result, names):
    original = json.loads((stage / "manifest.json").read_text())["assets"]["rv64"]
    disk = result / "private.img"
    subprocess.run(
        ["cp", "--sparse=always", "--reflink=auto", original["image"], disk], check=True
    )
    if base.sha256(disk) != original["image_sha256"]:
        raise ValueError("official image mismatch")
    with (result / "image.log").open("w") as log:
        if subprocess.run(
            ["e2fsck", "-fy", disk], stdout=log, stderr=log
        ).returncode not in (0, 1):
            raise ValueError("private filesystem preparation failed")
        for name in names:
            for arg in [
                f"write {name} /{name}",
                f"set_inode_field /{name} mode 0100755",
            ]:
                subprocess.run(
                    ["debugfs", "-w", "-R", arg, disk],
                    check=True,
                    cwd=result,
                    stdout=log,
                    stderr=log,
                )
            actual = subprocess.check_output(
                ["debugfs", "-R", f"cat /{name}", disk], stderr=log
            )
            if actual != (result / name).read_bytes():
                raise ValueError(f"incorrect copy of {name}")
    return disk


def host_peer(service, forward_port):
    def exchange(conn):
        with conn:
            conn.settimeout(15)
            if conn.recv(1) != b"P":
                raise ValueError("missing readiness byte")
            conn.sendall(b"ab")
            conn.shutdown(socket.SHUT_WR)
            if conn.recv(1) != b"R":
                raise ValueError("missing reply after half-close")

    service.settimeout(60)
    exchange(service.accept()[0])
    exchange(socket.create_connection(("127.0.0.1", forward_port), timeout=15))


def external(stage, dest, disk, digest, node):
    dest.mkdir()
    (dest / "assets").symlink_to(stage / "assets", target_is_directory=True)
    manifest = json.loads((stage / "manifest.json").read_text())
    asset = manifest["assets"]["rv64"]
    base.verify_kernel_files(stage / "assets/rv64", asset)
    asset.update(image=str(disk), image_sha256=digest)
    command = shlex.split(
        subprocess.check_output(
            [
                ROOT / "venuos/scripts/run-qemu.sh",
                "--arch",
                "rv64",
                "--image",
                disk,
                "--kernel-bin",
                stage / "assets/rv64/starryos.bin",
                "--initrd",
                stage / "assets/rv64/starryos.initramfs.cpio",
                "--dry-run",
            ],
            text=True,
        )
    )
    net = command.index("-netdev") + 1
    if command[net] != "user,id=net" or not any(
        "snapshot=on" in arg for arg in command
    ):
        raise ValueError("unexpected QEMU boot wiring")
    with socket.socket() as service:
        service.bind(("127.0.0.1", 0))
        service.listen(1)
        with socket.socket() as reserve:
            reserve.bind(("127.0.0.1", 0))
            port = reserve.getsockname()[1]
        command[net] += f",hostfwd=tcp:127.0.0.1:{port}-:37731"
        markers = [f"ACK_ABI_{n}_OK" for n in range(len(CASES))]
        guest = [f"/remote-abi {service.getsockname()[1]}"]
        guest += [f"/{name} && echo {marker}" for name, marker in zip(CASES, markers)]
        manifest.update(
            requested_node=node,
            affinity_mode="qmp-vcpu",
            official_workload=False,
            measurement="external TCP ABI",
            guest_command=" && ".join(guest),
        )
        base.write_json(dest / "manifest.json", manifest)
        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
            host = pool.submit(host_peer, service, port)
            report = base.run_round(
                dest, manifest, "rv64", 1, 160, qemu_command=command
            )
            host.result()
    rows = (dest / "rv64-1/console.log").read_text(errors="replace").splitlines()
    required = ["EXTERNAL_TCP_OK", *markers]
    required += [
        f"EXTERNAL_TCP side={side} ato=10000 nodelay={n}"
        for side in ("active", "passive")
        for n in (0, 1)
    ]
    if (
        not report["ok"]
        or report["script_exit"] != 0
        or any(rows.count(m) != 1 for m in required)
    ):
        raise ValueError(f"incomplete ABI checks: {dest}")
    print(
        f"{stage.name}: physically routed active/passive/ATO/NODELAY/EAGAIN/PEEK/EOF and {len(CASES)} existing cases passed"
    )
