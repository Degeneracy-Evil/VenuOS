#!/usr/bin/env python3
"""Rebuild the evidence summaries directly from pinned manifests and raw console logs."""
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

PIN = "5d2f5819f634a68df8f658a1ca77b293d1869251"
CANDIDATE_SOURCE = "9198b1925cd06286bcb732675c1c390f38b1845f"
ARMS = ("control", "candidate")
REAL = "protect_resident_16m"
NOOP = "protect_noop_16m"
CASES = {REAL: 32, NOOP: 1024}
GB = 16 * 1024**2
PASS = "MPROTECT_SEMANTICS_PASS contents permissions hole private_cow"
SOURCE = Path(__file__).resolve().parent / "source"

def read(p):
    return json.loads(p.read_text())

def write(p, obj):
    temp = p.with_suffix(".tmp")
    temp.write_text(json.dumps(obj, indent=2, ensure_ascii=False) + "\n")
    temp.replace(p)

def digest(data):
    return hashlib.sha256(data).hexdigest()

def log_copy(output, tag, data):
    key = "evidence/" + tag + ".console.log.gz"
    (output / key).write_bytes(gzip.compress(data, mtime=0))
    return {"file": key, "bytes": len(data), "sha256": digest(data)}

def audit_log(data, n):
    # The upstream probe's MICRO_RESULT JSON rows, unchanged from cpu-mm-probes/run.py.
    # That full-suite runner also requires all 34 cases; this guest executes two.
    lines = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", data.decode(errors="replace")).splitlines()
    assert lines.count(PASS) == 1 and lines.count("BUILDSTORM_SCRIPT_EXIT=0") == 1
    assert sum("synchronous SIGSEGV memory fault" in v and "WRITE | USER" in v for v in lines) == 1
    assert not any(v.startswith("MICRO_FAIL") for v in lines)
    rows = [json.loads(v.split(" ",1)[1]) for v in lines if v.startswith("MICRO_RESULT ")]
    assert [v["case"] for v in rows] == list(CASES)
    for row in rows:
        case = row["case"]
        assert lines.count("MICRO_BEGIN " + case) == 1
        assert int(row["check"],16) == 9 and row["ns"] > 0
        assert (row["operations"], row["bytes"], row["sample"]) == (CASES[case], CASES[case]*GB, n)
    return rows

def read_inputs(run):
    configs = [tomllib.loads((run / (a+".toml")).read_text()) for a in ARMS]
    assert configs[1]["features"].count("starry-kernel/venuos-mprotect-unchanged") == 1
    configs[1]["features"].remove("starry-kernel/venuos-mprotect-unchanged")
    assert configs[0] == configs[1]
    assets = {}
    plat = {}
    for a in ARMS:
        path = run / a / "manifest.json"
        m = read(path)
        assert m["commit"] == PIN and m["kernel_kind"] == "starry"
        v = m["assets"]["la64"]
        assert (v["smp"], v["memory"], v["symbol_archive_verified"]) == (12,"8G",True)
        assert m["config_sha256"] == digest((run / (a+".toml")).read_bytes())
        env = dict(qemu=v["qemu_version"], qemu_sha256=v["qemu_sha256"], smp=12,
                   memory=v["memory"], official_image_sha256=v["image_sha256"],
                   firmware={k:v["kernel_sha256"][k] for k in ("code.fd","vars-template.fd")})
        if plat: assert plat==env
        plat=env
        assets[a]=dict(config_sha256=m["config_sha256"], boot_inputs_sha256=v["kernel_sha256"],
                       manifest_sha256=digest(path.read_bytes()))
        assert not (run / a / "working-tree.patch").read_bytes()
    assert assets["control"]["boot_inputs_sha256"]["starryos.bin"] != assets["candidate"]["boot_inputs_sha256"]["starryos.bin"]
    assert digest((SOURCE/"candidate.toml").read_bytes()) == assets["candidate"]["config_sha256"]
    binary=digest((run/"mprotect-probe").read_bytes())
    assert (run/"guest.sha256").read_text().split()[0] == binary
    source = run/"source"
    assert subprocess.check_output(["git","-C",str(source),"rev-parse","HEAD"],text=True).strip()==PIN
    paths=["venuos/experiments/cpu-mm-probes/probe.c","venuos/scripts/buildstorm-baseline.py",
           "venuos/scripts/run-frozen-buildstorm.py","venuos/scripts/run-qemu.sh",
           "venuos/scripts/qemu_pinning.py","venuos/upstream/buildstorm/judge_buildstorm-glibc.py"]
    return dict(kernel_source=PIN, candidate_toml_source=CANDIDATE_SOURCE, platform=plat, arms=assets,
                guest_compiler=(run/"guest-compiler.txt").read_text().splitlines()[0],
                guest_elf_sha256=binary, guest_c_sha256=digest((run/"guest.c").read_bytes()),
                pinned_repo_inputs={p:digest((source/p).read_bytes()) for p in paths})

def boot_arguments(d, asset):
    full=shlex.split((d/"cmd.txt").read_text())
    args=full[full.index("--")+1:]
    assert args[0]==asset["qemu"] and "-plugin" not in args
    for flag,val in (("-machine","virt"),("-cpu","la464"),("-smp","12"),("-m","8G")):
        assert args.count(flag)==1 and args[args.index(flag)+1]==val
    images=[args[i+1] for i,arg in enumerate(args) if arg=="-drive"]
    assert f"id=disk0,if=none,format=raw,file={asset['image']},snapshot=on" in images
    assert "virtio-blk-pci,drive=disk0" in args
    replacements={asset["qemu"]:"{official-qemu}", asset["image"]:"{image}",
                  str(d.parent/"assets/la64/code.fd"):"{code.fd}",str(d/"vars.fd"):"{vars-copy}",
                  str(d/"esp"):"{private-esp}"}
    normalized=[]
    for arg in args:
        for path,label in replacements.items():
            arg=arg.replace(path,label)
        normalized.append(arg)
    assert not any("/home/" in arg for arg in normalized)
    return normalized

def collect_micro(run, output, inputs):
    trials=[]; pairs=[]
    for n in range(1,4):
        values={}
        for arm in (ARMS[::-1] if n==2 else ARMS):
            case_dir=run/"micro"/f"{n}-{arm}"
            checked=read(case_dir/"checked.json")
            folder=case_dir / Path(checked["attempt"]).name
            d=folder/"la64-1"
            m=read(folder/"manifest.json"); asset=m["assets"]["la64"]
            r=read(d/"result.json"); aff=read(d/"affinity.json")
            assert r["ok"] and r["script_exit"]==0 and r["timeout"] is False
            assert m["commit"]==PIN and m["official_workload"] is False
            assert asset["kernel_sha256"]==inputs["arms"][arm]["boot_inputs_sha256"]
            assert asset["qemu_sha256"]==inputs["platform"]["qemu_sha256"]
            image=asset["image_sha256"]
            assert image==checked["image_sha256"] and image!=inputs["platform"]["official_image_sha256"]
            assert inputs.setdefault("private_diagnostic_image_sha256",image)==image
            assert m["guest_command"]==f"/glibc/busybox taskset 1 /mprotect-probe {n}"
            argv=boot_arguments(d,asset)
            assert inputs["platform"].setdefault("boot_argv",argv)==argv
            assert aff["node"]==1 and len(set(aff["vcpu_cpus"]))==12
            for k in ("vcpu_cpus","emulator_cpus"):
                assert aff[k]==checked[k] and inputs["platform"].setdefault(k,aff[k])==aff[k]
            data=(d/"console.log").read_bytes()
            rows=audit_log(data,n)
            assert rows==checked["rows"]
            total=sum(x["ns"] for x in rows)
            times={x["case"]:x["ns"] for x in rows}; values[arm]=times
            trials.append(dict(pair=n,arm=arm,guest_ns=times,guest_ns_per_call={x["case"]:x["ns"]/x["operations"] for x in rows},
                               guest_exit=0,guest_checksum=9,passed_semantics=True,
                               host_wall_s=r["wall_s"],host_wall_less_both_guest_loops_s=r["wall_s"]-total/1e9,
                               console=log_copy(output,f"micro-{n}-{arm}",data)))
        pairs.append({k:values["candidate"][k]/values["control"][k] for k in CASES})
    ratio={k:statistics.median(row[k] for row in pairs) for k in CASES}
    assert read(run/"micro-summary.json")["median_paired_ratios"]==ratio
    medians={arm:{k:statistics.median(row["guest_ns_per_call"][k] for row in trials if row["arm"]==arm) for k in CASES} for arm in ARMS}
    return dict(case_geometry=dict(range_bytes=GB,base_page_bytes=4096,operations=CASES,scale=4),
                timed="Guest monotonic clock around mprotect calls only. mmap, prefault, fill, readback and semantic checks are outside both loops. Reported bytes are logical span times operations.",
                checks="Each run checked full resident contents, ENOMEM across the unmapped middle page, read-only write -> child SIGSEGV, writable-private mprotect after fork -> child write isolated. The program emits the common marker only after all assertions; the write SIGSEGV also appears in each kernel log.",
                wall_residual="Host launch-to-exit wall minus two guest monotonic durations, a mixed-clock residual including boot, scheduler, setup, checks and teardown; it is not kernel-exclusive time.",
                trials=trials,paired_candidate_over_control=pairs,median_paired_ratio=ratio,
                median_ns_per_call=medians,
                median_host_wall_s={a:statistics.median(t["host_wall_s"] for t in trials if t["arm"]==a) for a in ARMS},
                median_mixed_clock_residual_s={a:statistics.median(t["host_wall_less_both_guest_loops_s"] for t in trials if t["arm"]==a) for a in ARMS},
                gate=dict(noop_max=0.5,real_change_max=1.05,
                    passed=ratio[NOOP]<=0.5 and ratio[REAL]<=1.05))

def official(run, output, inputs, arm):
    folder=run/("official-"+arm); d=folder/"la64-1"
    m=read(folder/"manifest.json"); r=read(folder/"screen-result.json")
    assert r==read(d/"result.json") and r["ok"] and r["script_exit"]==0 and r["elapsed_s"]>0
    assert m["commit"]==PIN and m["official_workload"] and m["guest_command"]=="/bin/sh /glibc/buildstorm_testcode.sh"
    asset=m["assets"]["la64"]; a=inputs["arms"][arm]
    assert asset["kernel_sha256"]==a["boot_inputs_sha256"] and m["frozen_input"]["manifest_sha256"]==a["manifest_sha256"]
    assert asset["image_sha256"]==inputs["platform"]["official_image_sha256"]
    assert asset["qemu_sha256"]==inputs["platform"]["qemu_sha256"]
    assert boot_arguments(d,asset)==inputs["platform"]["boot_argv"]
    assert read(folder/"cache-precondition.json")["history_bytes"][-2:]==[0,0]
    aff=read(d/"affinity.json")
    assert aff["node"]==1 and all(aff[k]==inputs["platform"][k] for k in ("vcpu_cpus","emulator_cpus"))
    data=(d/"console.log").read_bytes(); log=data.decode(errors="replace")
    assert re.findall(r"(?m)^BUILDSTORM_SCRIPT_EXIT=(\d+)\r?$",log)==["0"]
    comp=re.findall(r"(?m)^BUILDSTORM_COMPILE mode=multi ok=true elapsed_s=([\d.]+) cores=(\d+) bytes=(\d+)",log)
    assert len(comp)==1 and float(comp[0][0])==r["elapsed_s"] and int(comp[0][1])==12 and int(comp[0][2])>=500000
    judge=json.loads((d/"judge.txt").read_text().splitlines()[-1])
    again=subprocess.check_output(["python3",str(run/"source/venuos/upstream/buildstorm/judge_buildstorm-glibc.py"),str(d/"console.log")],text=True)
    assert judge==json.loads(again.splitlines()[-1]) and len(judge)==4 and all(t["pass"]==t["total"] for t in judge)
    return dict(compile_s=r["elapsed_s"],wall_s=r["wall_s"],phases=r["phases"],cores=int(comp[0][1]),bytes=int(comp[0][2]),
                score=sum(t["score"] for t in judge),judge=judge,guest_exit=0,cold_private_disk=True,
                console=log_copy(output,"official-"+arm,data))

def verify_bundle(out):
    inputs=read(out/"inputs.json")
    micro=read(out/"micro.json")
    for row in micro["trials"]:
        data=gzip.decompress((out/row["console"]["file"]).read_bytes())
        assert digest(data)==row["console"]["sha256"]
        raw=audit_log(data,row["pair"])
        assert {r["case"]:r["ns"] for r in raw}==row["guest_ns"]
        assert {r["case"]:r["ns"]/r["operations"] for r in raw}==row["guest_ns_per_call"]
    trials=micro["trials"]
    assert [(x["pair"],x["arm"]) for x in trials]==[(n,a) for n in range(1,4) for a in (ARMS[::-1] if n==2 else ARMS)]
    paired=[]
    for n in range(1,4):
        t={x["arm"]:x["guest_ns"] for x in trials if x["pair"]==n}
        paired.append({k:t["candidate"][k]/t["control"][k] for k in CASES})
    assert micro["paired_candidate_over_control"]==paired
    assert micro["median_paired_ratio"]=={k:statistics.median(p[k] for p in paired) for k in CASES}
    assert micro["median_ns_per_call"]=={a:{k:statistics.median(x["guest_ns_per_call"][k] for x in trials if x["arm"]==a) for k in CASES} for a in ARMS}
    if (out/"official.json").is_file():
        report=read(out/"official.json")
        for row in report["by_arm"].values():
            data=gzip.decompress((out/row["console"]["file"]).read_bytes())
            assert digest(data)==row["console"]["sha256"]
            log=data.decode(errors="replace")
            matches=re.findall(r"(?m)^BUILDSTORM_COMPILE mode=multi ok=true elapsed_s=([\d.]+) cores=(\d+) bytes=(\d+)",log)
            assert len(matches)==1 and (float(matches[0][0]),int(matches[0][1]),int(matches[0][2]))==(row["compile_s"],row["cores"],row["bytes"])
            assert re.findall(r"(?m)^BUILDSTORM_SCRIPT_EXIT=(\d+)\r?$",log)==["0"]
            assert row["score"]==sum(x["score"] for x in row["judge"])
        b,c=(report["by_arm"][arm]["compile_s"] for arm in ARMS)
        assert report["control_minus_candidate_s"]==b-c and report["paired_ratio"]==c/b
    assert inputs["kernel_source"]==PIN and inputs["candidate_toml_source"]==CANDIDATE_SOURCE
    print("Verified",len(micro["trials"]),"targeted consoles;", "official pair present" if (out/"official.json").exists() else "official pair pending")

def main():
    cli=argparse.ArgumentParser(description=__doc__)
    cli.add_argument("run_or_archive",type=Path)
    cli.add_argument("output",type=Path,nargs="?")
    cli.add_argument("--complete",action="store_true")
    a=cli.parse_args()
    if a.output is None:
        return verify_bundle(a.run_or_archive)
    run=a.run_or_archive.resolve(); out=a.output.resolve(); (out/"evidence").mkdir(exist_ok=True,parents=True)
    inputs=read_inputs(run); micro=collect_micro(run,out,inputs)
    write(out/"micro.json",micro);write(out/"inputs.json",inputs)
    if a.complete:
        by_arm={arm:official(run,out,inputs,arm) for arm in ARMS}
        b,c=(by_arm[k]["compile_s"] for k in ARMS)
        write(out/"official.json",dict(by_arm=by_arm,control_minus_candidate_s=b-c,paired_ratio=c/b,
              scope="Single cold-disk screening pair. One observation per kernel; no variance estimate or stable whole-workload attribution."))
    verify_bundle(out)

if __name__=="__main__":
    main()
