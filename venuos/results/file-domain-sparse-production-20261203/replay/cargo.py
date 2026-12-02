from pathlib import Path
import fcntl,importlib,json,os,re,shlex,statistics,subprocess,sys
d=Path(__file__).resolve().parent
lock=(d/"node1.lock").open("a")
fcntl.flock(lock,fcntl.LOCK_EX)
root=d.parents[3]
sys.path.insert(0,str(root/"venuos/scripts"))
sys.path.insert(0,str(root/"venuos/experiments/fault-plan"))
base=importlib.import_module("buildstorm-baseline")
importlib.import_module("run").bind("120-147",1)
qemu=Path.home()/"opt/qemu-10.0.2/bin/qemu-system-riscv64"
os.environ["QEMU_BIN_DIR"]=str(qemu.parent)
img=d.parent/"inode-cap64-real/io.img"
pairs=[("control","candidate"),("candidate","control"),("control","candidate")]
def collect(arm,i,suite):
    asset=d.parent/("venuos" if arm=="control" else "inode-sparse/kernel")
    import hashlib
    identity=json.loads((asset/"frozen.json").read_text())
    for name in ("starryos.bin","starryos.initramfs.cpio"):
        assert hashlib.sha256((asset/name).read_bytes()).hexdigest()==identity["assets"][name]
    out=d/f"{suite}-{i}-{arm}"
    if (out/"sample.json").exists():
        receipt=json.loads((out/"sample.json").read_text())
        assert receipt["hashes"]==identity
        return receipt["medians"]
    out.mkdir()
    guest="/bin/busybox taskset -c 0 /link-test" if suite=="links" else "/bin/sh /reference-mini.sh"
    manifest=dict(assets={"rv64":{"qemu":str(qemu)}},guest_command=guest,affinity_mode="qmp-vcpu",requested_node=1,official_workload=False)
    cmd=[root/"venuos/scripts/run-qemu.sh","--arch","rv64","--image",img,"--smp","8","--mem","8G","--initrd",asset/"starryos.initramfs.cpio","--kernel-bin",asset/"starryos.bin","--dry-run"]
    qcmd=shlex.split(subprocess.check_output(cmd,text=True))
    assert any("snapshot=on" in a for a in qcmd)
    assert base.run_round(out,manifest,"rv64",1,120,qemu_command=qcmd)["ok"]
    files=out/"rv64-1"
    assert json.loads((files/"affinity.json").read_text())["vcpu_cpus"]==list(range(120,136,2))
    log=(files/"console.log").read_text(errors="replace").splitlines()
    if suite=="links":
        assert log.count("LINK_OK")==1
        rows={str(k):[] for k in (6,59,60,130)}
        for s in log:
            if m:=re.fullmatch(r"LINK (\d+) (\d+) (\d+)",s):
                label,idx,ns=m.groups()
                assert len(rows[label])==int(idx)
                rows[label].append(int(ns))
        assert all(len(x)==5 and min(x)>0 for x in rows.values())
    else:
        assert log.count("MINI_OK")==1
        times=[m.groups() for line in log if (m:=re.fullmatch(r"MINI_ROUND (\d+) ([\d.]+)",line))]
        assert [x[0] for x in times]==["0","1","2","3"]
        rows={"cargo":[float(x[1]) for x in times[1:]]}
    medians={k:statistics.median(v) for k,v in rows.items()}
    base.write_json(out/"sample.json",dict(hashes=identity,medians=medians,rows=rows))
    print(suite,i,arm,medians,flush=True)
    return medians
for suite in ("cargo",):
    ratios=[]
    for i,order in enumerate(pairs,1):
        result={arm:collect(arm,i,suite) for arm in order}
        ratios.append({k:result["candidate"][k]/n for k,n in result["control"].items()})
    med={k:statistics.median(x[k] for x in ratios) for k in ratios[0]}
    if suite=="links":
        passed=all(med[k]<=.95 and max(x[k] for x in ratios)<1 for k in ["6","59"]) and all(med[k]<=1.03 for k in ["60","130"])
    else:
        passed=med["cargo"]<=.98 and sum(x["cargo"]<1 for x in ratios)>=2
    base.write_json(d/f"{suite}-screen.json",dict(pairs=ratios,median_ratios=med,eligible=passed))
    if not passed: break
