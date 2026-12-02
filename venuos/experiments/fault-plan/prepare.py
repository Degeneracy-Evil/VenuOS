"""Compile the fixed RV64 guest and install it on a private ext4 disk."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile


HERE = Path(__file__).resolve().parent


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def prepare(source, output, compiler):
    output.mkdir(parents=True)
    program = output / "fault-plan"
    data = output / "fault-data"
    subprocess.run(
        [compiler, "-O2", "-static", "-fno-pie", "-no-pie", "-pthread", "-Wall",
         "-Wextra", "-Werror", HERE / "probe.c", "-o", program],
        check=True,
    )
    with data.open("wb") as stream:
        for page in range(4096):
            stream.write(bytes([page % 251 + 1]) * 4096)
    disk = output / "disk.img"
    subprocess.run(["cp", "--sparse=always", "--reflink=auto", "--", source, disk], check=True)
    assert not source.samefile(disk)
    with (output / "prepare.log").open("w") as log:
        checked = subprocess.run(["e2fsck", "-fy", disk], stdout=log, stderr=log)
        if checked.returncode not in (0, 1):
            raise RuntimeError(f"private image fsck returned {checked.returncode}")
        for item in (program, data):
            command = f'write "{item.resolve()}" /{item.name}'
            subprocess.run(["debugfs", "-w", "-R", command, disk], stdout=log, stderr=log, check=True)
        subprocess.run(["debugfs", "-w", "-R", "set_inode_field /fault-plan mode 0100755", disk],
                       check=True, stdout=log, stderr=log)
        for item in (program, data):
            with tempfile.TemporaryDirectory(dir=output) as tmp:
                restored = Path(tmp) / item.name
                command = f'dump /{item.name} "{restored.resolve()}"'
                subprocess.run(["debugfs", "-R", command, disk], check=True, stdout=log, stderr=log)
                assert sha256(item) == sha256(restored)
    inputs = {item.name: sha256(item) for item in (program, data, disk)}
    inputs["compiler"] = subprocess.check_output([compiler, "--version"], text=True).splitlines()[0]
    (output / "inputs.json").write_text(json.dumps(inputs, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--compiler", default="riscv64-linux-musl-gcc")
    args = parser.parse_args()
    prepare(args.image, args.output, args.compiler)
