"""Boot a clean Linux reference on the same official QEMU and disk as StarryOS."""
import argparse
import importlib
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

here = Path(__file__).resolve().parent
repo = Path(subprocess.check_output(["git", "-C", str(here), "rev-parse", "--show-toplevel"], text=True).strip())
sys.path.insert(0, str(repo / "venuos/scripts"))
baseline = importlib.import_module("buildstorm-baseline")
judge = importlib.import_module("run-cagent")


def read(path):
    return json.loads(path.read_text())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=("rv64","la64"), required=True)
    parser.add_argument("--kernel", required=True, type=Path)
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--frozen", type=Path, default=here.parents[1]/"frozen/manifest.json")
    args = parser.parse_args()
    arch = args.arch
    frozen = read(args.frozen)
    origin = frozen["assets"][arch]
    asset = {k: origin[k] for k in ("qemu","qemu_sha256","image","image_sha256","smp","memory")}
    kernel = args.kernel.resolve()
    append = "root=/dev/vda rootfstype=ext4 rootwait rw console=ttyS0,115200 earlycon" + ("=sbi" if arch=="rv64" else "") + " init=/bin/sh"
    env = dict(os.environ, QEMU_BIN_DIR=str(Path(asset["qemu"]).parent))
    command = [repo/"venuos/scripts/run-qemu.sh", "--arch", arch, "--kernel", "linux", "--kernel-bin", kernel,
               "--image", asset["image"], "--smp", str(asset["smp"]), "--mem", asset["memory"], "--append", append, "--dry-run"]
    qemu = shlex.split(subprocess.check_output(command, env=env, text=True))
    if qemu[0] != asset["qemu"] or not any("snapshot=on" in arg for arg in qemu):
        raise RuntimeError("QEMU executable or snapshot mismatch")
    guest = ("export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin; "
             "/bin/busybox mount -t proc proc /proc && /bin/busybox mount -t sysfs sysfs /sys "
             "&& /bin/busybox mkdir -p /dev/pts && /bin/busybox mount -t devpts devpts /dev/pts "
             "&& /bin/busybox ifconfig lo 127.0.0.1 up && cd /glibc "
             "&& echo CAGENT_LINUX_READY && /bin/busybox uname -a && /bin/busybox cat /sys/devices/system/cpu/online "
             "&& /bin/busybox cat /sys/class/net/lo/mtu && /bin/bash ./cagent_testcode.sh")
    if arch == "la64":
        guest = guest.replace("/bin/busybox", "/glibc/busybox")
    if args.dry_run:
        print(shlex.join(qemu),guest,sep="\n")
        return
    for key in ("qemu","image"):
        if baseline.sha256(Path(asset[key])) != asset[key+"_sha256"]:
            raise RuntimeError("Frozen asset mismatch: "+key)
    asset["kernel_sha256"] = baseline.sha256(kernel)
    run_dir = Path(tempfile.mkdtemp(prefix=arch+"-trial-",dir=here))
    manifest = dict(source=str(args.frozen),linux_kernel=str(kernel),assets={arch:asset},kernel_kind="linux",
                    affinity_mode="qmp-vcpu",official_workload=False,requested_node=frozen["requested_node"],
                    measurement="cagent-linux-reference",guest_command=guest)
    baseline.write_json(run_dir/"manifest.json",manifest)
    result = baseline.run_round(run_dir,manifest,arch,1,160,qemu_command=qemu)
    console = (run_dir/(arch+"-1/console.log")).read_text(errors="replace")
    scores, complete = judge.score(console)
    baseline.write_json(run_dir/"judge.json", scores)
    summary = dict(result=result,arch=arch,complete=complete,passed=sum(c["pass"] for c in scores),
                   score=round(sum(c["score"] for c in scores),2),failed=[c["name"] for c in scores if not c["pass"]])
    baseline.write_json(run_dir/"summary.json", summary)
    print(run_dir,summary,flush=True)
    if not (result["ok"] and complete and "CAGENT_LINUX_READY" in console.splitlines()):
        raise RuntimeError("Incomplete guest run: "+str(run_dir))


if __name__=="__main__":
    main()
