"""Export the RV64 range-flush screen from raw console data and project check logs."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import re
import shlex
import statistics
import subprocess
import tomllib

PIN="5d2f5819f634a68df8f658a1ca77b293d1869251"
ARMS=("control","candidate")
GEOMETRY={"protect_1page":(1024,4096),"protect_resident_64k":(1024,65536),
          "protect_resident_2m":(256,2097152),"protect_remote_2m":(256,2097152)}
def read(p):
    return json.loads(p.read_text())
def sha(data):
    return hashlib.sha256(data).hexdigest()
def pack(out,name,src):
    buf=src.read_bytes()
    path=f"evidence/{name}.gz"
    (out/path).write_bytes(gzip.compress(buf,mtime=0))
    return dict(file=path,sha256=sha(buf),size=len(buf))
def rows(buf,n):
    lines=buf.decode(errors="replace").splitlines()
    assert lines.count("RANGE_PROBE_PASS")==1 and lines.count("BUILDSTORM_SCRIPT_EXIT=0")==1
    result=[json.loads(x.split(" ",1)[1]) for x in lines if x.startswith("MICRO_RESULT ")]
    assert [r["case"] for r in result]==list(GEOMETRY)
    for r in result:
        ops,size=GEOMETRY[r["case"]]
        assert (r["sample"],r["operations"],r["bytes"])==(n,ops,ops*size)
        check=int(r["check"],16)
        assert r["ns"]>0 and (check>0 if r["case"]=="protect_remote_2m" else check==9)
    return result

def collect(d,out):
    (out/"evidence").mkdir(exist_ok=True,parents=True)
    assert read(d/"micro-summary.json")["pin"]==PIN
    source_sha=sha((d/"source.patch").read_bytes())
    assert source_sha==sha(gzip.decompress((Path(__file__).parent/"source/source.patch.gz").read_bytes()))
    configs=[tomllib.loads((d/(a+".toml")).read_text()) for a in ARMS]
    configs[1]["features"].remove("starry-kernel/venuos-rv64-qemu-tcg-range-flush")
    assert configs[0]==configs[1]
    env=read(d/"bounds.json")["official_assets"]
    frozen={}
    for a in ARMS:
        m=read(d/a/"manifest.json");v=m["assets"]["rv64"]
        assert all(v[k]==vv for k,vv in env.items()) and m["commit"]==PIN
        assert v["symbol_archive_verified"] and m["config_sha256"]==sha((d/(a+".toml")).read_bytes())
        assert sha((d/a/"working-tree.patch").read_bytes())==source_sha
        frozen[a]=dict(kernel_inputs_sha256=v["kernel_sha256"],config_sha256=m["config_sha256"],manifest_sha256=sha((d/a/"manifest.json").read_bytes()))
    assert frozen["control"]["kernel_inputs_sha256"]["starryos.bin"]!=frozen["candidate"]["kernel_inputs_sha256"]["starryos.bin"]
    results=[];pairs=[];pin={};disks=set()
    for n in range(1,4):
        arms={}
        for a in (ARMS[::-1] if n==2 else ARMS):
            t=d/"micro"/f"{n}-{a}"
            v=read(t/"checked.json")
            run=t/Path(v["attempt"]).name
            where=run/"rv64-1";raw=where/"console.log";checked=rows(raw.read_bytes(),n)
            assert v["rows"]==checked
            m=read(run/"manifest.json"); asset=m["assets"]["rv64"]
            assert m["commit"]==PIN and not m["official_workload"]
            assert asset["kernel_sha256"]==frozen[a]["kernel_inputs_sha256"] and asset["qemu_sha256"]==env["qemu_sha256"]
            assert v["image_sha256"]==asset["image_sha256"];disks.add(v["image_sha256"])
            result=read(where/"result.json");aff=read(where/"affinity.json")
            assert result["ok"] and result["script_exit"]==0 and not result["timeout"]
            args=shlex.split((where/"cmd.txt").read_text())
            assert all(args[args.index(f)+1]==val for f,val in (("-smp","8"),("-m","8G"),("-bios","default"),("-cpu","rv64")))
            assert any("file="+asset["image"]+",snapshot=on" in arg for arg in args)
            assert aff["node"]==1 and len(set(aff["vcpu_cpus"]))==8
            for k in ("vcpu_cpus","emulator_cpus"): assert pin.setdefault(k,aff[k])==aff[k]
            arms[a]={r["case"]:r["ns"] for r in checked}
            results.append(dict(arm=a,pair=n,rows=checked,ns_per_call={r["case"]:r["ns"]/r["operations"] for r in checked},
                                host_wall_s=result["wall_s"],script_exit=0,console=pack(out,f"micro-{n}-{a}",raw)))
        pairs.append({k:arms["candidate"][k]/arms["control"][k] for k in GEOMETRY})
    assert len(disks)==1 and env["image_sha256"] not in disks
    ratio={k:statistics.median(x[k] for x in pairs) for k in GEOMETRY}
    assert read(d/"micro-summary.json")["median_paired_ratios"]==ratio
    binary={name:sha((d/name).read_bytes()) for name in ("rv-range","mm-transition")}
    proof={}
    if (d/"checks.done").exists():
        for test,markers in {"abi-control":["PASS: shared mm protect/block/wake/yield transition","ALL TESTS PASSED","RANGE_ABI_EXIT=0"],
                             "abi-candidate":["PASS: shared mm protect/block/wake/yield transition","ALL TESTS PASSED","RANGE_ABI_EXIT=0"],
                             "paging":["CPU_PAGING_OK"],"ktest":["AXTEST_SUITE_OK","mprotect_unpublished_commit_restores_pte_and_vma"],
                             "clippy":[],"fmt":[],"seams":[]}.items():
            p=d/"checks"/(test+".log")
            if test!="seams": assert (d/"checks"/(test+".done")).exists()
            msg=p.read_text(errors="replace");assert all(v in msg for v in markers)
            if test=="ktest":assert re.search(r"AXTEST_SUMMARY pass=[1-9][0-9]* fail=0\b",msg)
            proof[test]=pack(out,test,p)
    official={}
    for a in ARMS:
        o=d/("official-"+a)
        if not (o/"screen-result.json").exists():continue
        r=read(o/"screen-result.json"); m=read(o/"manifest.json");t=o/"rv64-1"
        assert r["ok"] and r["script_exit"]==0 and r==read(t/"result.json") and m["official_workload"]
        assert m["assets"]["rv64"]["image_sha256"]==env["image_sha256"] and m["frozen_input"]["manifest_sha256"]==frozen[a]["manifest_sha256"]
        assert read(o/"cache-precondition.json")["history_bytes"][-2:]==[0,0]
        aff=read(t/"affinity.json"); assert all(aff[k]==v for k,v in pin.items())
        log=t/"console.log"; judge=json.loads((t/"judge.txt").read_text().splitlines()[-1])
        check=subprocess.check_output(["python3",str(d/"source/venuos/upstream/buildstorm/judge_buildstorm-glibc.py"),str(log)],text=True)
        assert judge==json.loads(check.splitlines()[-1])
        official[a]=dict(compile_s=r["elapsed_s"],judge=judge,console=pack(out,"official-"+a,log))
    report=dict(source_commit=PIN,source_patch_sha256=source_sha,platform=env,affinity=pin,arms=frozen,
                private_probe_image_sha256=next(iter(disks)),binaries_sha256=binary,
                trials=results,paired_ratio=pairs,median_paired_ratio=ratio,
                gate=read(d/"micro-summary.json")["gate"],checks=proof,official=official)
    (out/"results.json").write_text(json.dumps(report,indent=2)+"\n")

def verify(out):
    report=read(out/"results.json")
    packed_patch = Path(__file__).parent / "source/source.patch.gz"
    assert sha(gzip.decompress(packed_patch.read_bytes())) == report["source_patch_sha256"]
    assert len(report["trials"])==6
    for r in report["trials"]:
        proof=r["console"];raw=gzip.decompress((out/proof["file"]).read_bytes())
        assert sha(raw)==proof["sha256"] and rows(raw,r["pair"])==r["rows"]
    for proof in [*report["checks"].values(),*(r["console"] for r in report["official"].values())]:
        assert sha(gzip.decompress((out/proof["file"]).read_bytes()))==proof["sha256"]
    print("Verified six raw guest runs;",len(report["checks"]),"check logs;",len(report["official"]),"official runs.")

if __name__=="__main__":
    cli=argparse.ArgumentParser(description=__doc__)
    cli.add_argument("run_or_archive",type=Path);cli.add_argument("output",nargs="?",type=Path)
    arg=cli.parse_args()
    if arg.output:collect(arg.run_or_archive.resolve(),arg.output.resolve())
    verify((arg.output or arg.run_or_archive).resolve())
