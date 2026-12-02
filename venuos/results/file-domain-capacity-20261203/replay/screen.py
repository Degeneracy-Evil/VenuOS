"""Run one memory or miniCargo screen on its own private RV64 image."""
import argparse
import hashlib
import importlib
import json
import re
import shlex
import subprocess
import sys
from pathlib import Path

def sha(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()

p=argparse.ArgumentParser()
p.add_argument("--repo", required=True, type=Path)
p.add_argument("--kernel", required=True, type=Path)
p.add_argument("--image", required=True, type=Path)
p.add_argument("--image-sha256", required=True)
p.add_argument("--qemu", required=True, type=Path)
p.add_argument("--cpus", required=True)
p.add_argument("--node", required=True, type=int)
p.add_argument("--out", required=True, type=Path)
p.add_argument("--kind", required=True, choices=("cargo","memory-one","memory-many"))
args=p.parse_args()
root=args.repo.resolve()
sys.path[:0]=[str(root/"venuos/scripts"),str(root/"venuos/experiments/fault-plan")]
base=importlib.import_module("buildstorm-baseline")
importlib.import_module("run").bind(args.cpus,args.node)
assert sha(args.image)==args.image_sha256
identity=json.loads((args.kernel/"frozen.json").read_text())
for name in ("starryos.bin","starryos.initramfs.cpio"):
    assert sha(args.kernel/name)==identity["assets"][name]
cmd=[root/"venuos/scripts/run-qemu.sh","--arch","rv64","--image",args.image,
     "--smp","8","--mem","8G","--initrd",args.kernel/"starryos.initramfs.cpio",
     "--kernel-bin",args.kernel/"starryos.bin","--dry-run"]
qcmd=shlex.split(subprocess.check_output(cmd,text=True))
assert any("snapshot=on" in x for x in qcmd)
guest="/bin/sh /reference-mini.sh" if args.kind=="cargo" else "/shared-mm "+args.kind.split("-")[1]
manifest=dict(assets={"rv64":{"qemu":str(args.qemu.resolve())}},guest_command=guest,
              affinity_mode="qmp-vcpu",requested_node=args.node,official_workload=False)
args.out.mkdir()
assert base.run_round(args.out,manifest,"rv64",1,180,qemu_command=qcmd)["ok"]
files=args.out/"rv64-1"
placement=json.loads((files/"affinity.json").read_text())
assert placement["node"]==args.node and len(set(placement["vcpu_cpus"]))==8
lines=(files/"console.log").read_text(errors="replace").splitlines()
assert lines.count("BUILDSTORM_SCRIPT_EXIT=0")==1
if args.kind=="cargo":
    assert lines.count("MINI_OK")==1
    times=[m.groups() for s in lines if (m:=re.fullmatch(r"MINI_ROUND (\d+) ([\d.]+)",s))]
    assert [x[0] for x in times]==["0","1","2","3"]
    values={"warmup_s":float(times[0][1]),"samples_s":[float(x[1]) for x in times[1:]]}
else:
    mode=args.kind.split("-")[1]
    checksum=sum(1+i%251 for i in range(256)) if mode=="many" else 256
    assert lines.count(f"FILE_DOMAIN_MEMORY_PASS mode={mode} files=256 checksum={checksum}")==1
    values={}
    for line in lines:
        if line.startswith("FILE_DOMAIN_USAGE "):
            stage=re.search(r"stage=(\w+)",line)[1]
            values[stage]={name:int(raw) for name,raw in re.findall(r"(\w+):\s*(\d+)",line)}
    assert list(values)==["initial","warm","mapped","resident","unmapped","released"]
base.write_json(args.out/"sample.json",dict(kind=args.kind,values=values,source=identity,
    image_sha256=args.image_sha256,qemu_sha256=sha(args.qemu),serial_sha256=sha(files/"console.log")))
