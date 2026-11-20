"""Run BuildStorm with verified backing-image cache conditions after fixture hashing."""
from concurrent.futures import ThreadPoolExecutor, as_completed
import ctypes
from datetime import datetime
import importlib
import json
from pathlib import Path
import mmap
import os
import statistics
import subprocess
import sys
import threading
import time

output = Path(__file__).resolve().parent
root = output.parents[2]
sys.path.insert(0, str(root / "venuos/scripts"))
base = importlib.import_module("buildstorm-baseline")
pinning = importlib.import_module("qemu_pinning")
previous_la = output.parent / "idle-pull-20261119"
previous_rv = output.parent / "idle-pull-repeat-20261119"

PAGE = mmap.PAGESIZE
MINCORE = ctypes.CDLL(None, use_errno=True).mincore
MINCORE.argtypes = (ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p)
MINCORE.restype = ctypes.c_int
RESIDENT_BIT = bytes(x & 1 for x in range(256))
COLD_LIMIT_BYTES = 8 * 1024**2


def read(path):
    return json.loads(path.read_text())


def state(name, status, **details):
    base.write_json(output / f"{name}-status.json", dict(
        state=status, at=datetime.now().astimezone().isoformat(timespec="seconds"), **details,
    ))


def cached_bytes(image):
    with image.open("rb") as source:
        length = os.fstat(source.fileno()).st_size
        vectors = ctypes.create_string_buffer((length + PAGE - 1) // PAGE)
        # ACCESS_COPY permits getting the mapped address without touching a page.
        with mmap.mmap(source.fileno(), length, access=mmap.ACCESS_COPY) as mapping:
            anchor = ctypes.c_char.from_buffer(mapping)
            try:
                if MINCORE(ctypes.addressof(anchor), length, vectors) != 0:
                    errno = ctypes.get_errno()
                    raise OSError(errno, os.strerror(errno), image)
            finally:
                del anchor
        return vectors.raw.translate(RESIDENT_BIT).count(1) * PAGE


def clear_cache(image):
    for attempt in range(3):
        with image.open("rb") as backing:
            os.posix_fadvise(backing.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
        remaining = cached_bytes(image)
        if remaining <= COLD_LIMIT_BYTES:
            return remaining
        if attempt < 2:
            time.sleep(0.2)
    raise RuntimeError(f"{image}: {remaining} bytes still resident after cache advice")


def source_map():
    return {
        "la64": {variant: previous_la / name for variant, name in (
            ("control", "prepared-control"), ("candidate", "prepared-candidate-timing"))},
        "rv64": {variant: previous_rv / f"prepared-rv64-{variant}-timing"
                 for variant in ("control","candidate")},
    }


def build_plan():
    host = {node:[core for core in pinning.host_cores() if core.node == node] for node in (0,1)}
    prior_la = read(previous_la / "timing-plan.json")["pairs"]
    prior_rv = read(previous_rv / "rv64-timing-plan.json")["cores"]
    orders = [("control","candidate"),("candidate","control"),("control","candidate")]
    plan = []
    for arch, node, groups in (
        ("la64", 0, [pair["physical_cpu_set"] for pair in prior_la]), ("rv64", 1, prior_rv),
    ):
        for pair, (cpus, order) in enumerate(zip(groups, orders, strict=True), 1):
            plan.append(dict(name=f"{arch}-pair-{pair}", arch=arch, node=node, cpus=cpus,
                             rounds=[dict(variant=variant, cache="clear") for variant in order]))
    used = set().union(*(set(lane["cpus"]) for lane in plan))
    spare = [core for core in host[1] if not core.siblings & used]
    physical = base.TARGETS["la64"][1] + 2
    if len(spare) < physical:
        raise RuntimeError("not enough disjoint physical cores for LA64 cache pilot")
    pilot = sorted(set().union(*(core.siblings for core in spare[:physical])))
    plan.append(dict(name="la64-cache-pilot", arch="la64", node=1, cpus=pilot,
                     rounds=[dict(variant="control", cache=cache)
                             for cache in ("clear","keep","clear")]))
    sizes = [len(lane["cpus"]) for lane in plan]
    assert sum(sizes) == len(set().union(*(set(lane["cpus"]) for lane in plan)))
    for lane in plan:
        rounded = [core.siblings for core in host[lane["node"]]
                   if core.siblings <= set(lane["cpus"])]
        assert len(rounded) == base.TARGETS[lane["arch"]][1] + 2
        assert set().union(*rounded) == set(lane["cpus"])
    return plan


def fixture(lane, sources):
    name, arch = lane["name"], lane["arch"]
    folder = output / name
    folder.mkdir()
    manifests = {variant: read(path / "manifest.json") for variant, path in sources.items()}
    control, candidate = (manifests[key] for key in ("control","candidate"))
    assert control["build_config"]["sha256"] == candidate["build_config"]["sha256"]
    assets = {key: manifest["assets"][arch] for key, manifest in manifests.items()}
    for key in ("image","image_sha256","qemu","qemu_sha256","smp","memory"):
        assert assets["control"][key] == assets["candidate"][key]
    image = folder / "rootfs.img"
    original = Path(assets["control"]["image"])
    subprocess.run(["cp", "--reflink=auto", "--sparse=always", "--", original, image], check=True)
    with image.open("r+b") as clone:
        os.fdatasync(clone.fileno())
    assert base.sha256(image) == assets["control"]["image_sha256"]
    stat = image.stat()
    assert (stat.st_dev, stat.st_ino) != (original.stat().st_dev, original.stat().st_ino)
    sampled = cached_bytes(image)
    # Read the full file once before timing, just as the ordinary freeze runner does.
    assert sampled * 100 >= stat.st_size * 99, (name, sampled, stat.st_size)
    lane.update(image=dict(path=str(image), inode=stat.st_ino, device=stat.st_dev,
                           size=stat.st_size, cached_after_hash=sampled,
                           sha256=assets["control"]["image_sha256"]))
    for number, step in enumerate(lane["rounds"], 1):
        run = folder / f"{number}-{step['variant']}-{step['cache']}"
        run.mkdir()
        variant = step["variant"]
        frozen = sources[variant]
        manifest = manifests[variant].copy()
        asset = assets[variant].copy()
        asset["image"] = str(image)
        manifest.update(assets={arch:asset}, frozen_from=str(frozen),
                        measurement="backing-cache-test", requested_node=lane["node"],
                        cache_precondition=step["cache"],
                        guest_command="/bin/sh /glibc/buildstorm_testcode.sh")
        (run / "assets").symlink_to(frozen / "assets", target_is_directory=True)
        base.write_json(run / "manifest.json", manifest)
        step["output"] = str(run)
    base.write_json(folder / "plan.json", lane)
    return lane


def watch_phase(console, image, stop, samples):
    marker = b"BUILDSTORM_BEGIN mode=multi"
    tail = b""
    with_path = None
    try:
        while not stop.wait(1):
            if with_path is None and console.exists():
                with_path = console.open("rb")
            if with_path is None:
                continue
            raw = with_path.read()
            if marker in tail + raw:
                samples["timed_compile_begin"] = cached_bytes(image)
                return
            tail = (tail + raw)[-len(marker):]
    except Exception as error:
        samples["error"] = repr(error)
    finally:
        if with_path is not None:
            with_path.close()


def run_lane(name):
    folder = output / name
    lane = read(folder / "plan.json")
    arch, cpus = lane["arch"], lane["cpus"]
    image = Path(lane["image"]["path"])
    result_rows = []
    for number, step in enumerate(lane["rounds"], 1):
        run = Path(step["output"])
        manifest = read(run / "manifest.json")
        run_path = run / f"{arch}-1"
        state(name,"running", round=number, variant=step["variant"], cache=step["cache"])
        start_stat = image.stat()
        assert (start_stat.st_dev,start_stat.st_ino,start_stat.st_size) == (
            lane["image"]["device"],lane["image"]["inode"],lane["image"]["size"])
        samples = {"before_preconditioning":cached_bytes(image)}
        samples["before_qemu"] = clear_cache(image) if step["cache"]=="clear" else cached_bytes(image)
        base.write_json(run / "cache-residency.json", samples)
        stop = threading.Event()
        monitor = threading.Thread(target=watch_phase,args=(run_path/"console.log",image,stop,samples))
        monitor.start()
        try:
            result = base.run_round(run,manifest,arch,1,10800)
        finally:
            stop.set()
            monitor.join()
        samples["after_qemu"] = cached_bytes(image)
        assert "timed_compile_begin" in samples, samples
        pinned = read(run_path / "affinity.json")
        assert pinned["state"] == "exited" and pinned["reserved_cpus"] == cpus
        assert pinned["node"] == lane["node"]
        assert pinned["command"][pinned["command"].index("-accel")+1]=="tcg,thread=multi"
        assert any(f"file={image},snapshot=on" in arg for arg in pinned["command"])
        assert image.stat().st_mtime_ns==start_stat.st_mtime_ns
        assert result["ok"] and result["elapsed_s"]>0 and result["script_exit"]==0, result
        raw=(run_path/"console.log").read_text(errors="replace")
        match=base.COMPILE.findall(raw)
        assert len(match)==1 and base.EXIT.findall(raw)==["0"]
        elapsed, vcpus, size = match[0]
        assert float(elapsed)==result["elapsed_s"] and int(vcpus)==base.TARGETS[arch][1]
        base.write_json(run/"cache-residency.json",samples)
        base.write_json(run/"status.json",dict(state="complete",result=result))
        result_rows.append(dict(variant=step["variant"],cache=step["cache"],timing=result,
                                residency=samples,artifact_bytes=int(size)))
        base.write_json(folder/"rounds.json",result_rows)
    placements = [read(Path(step["output"])/f"{arch}-1/affinity.json") for step in lane["rounds"]]
    for key in ("reserved_cpus","vcpu_cpus","emulator_cpus"):
        assert all(item[key]==placements[0][key] for item in placements)
    state(name,"complete")


def summarize(arch):
    groups = [output/f"{arch}-pair-{n}" for n in (1,2,3)]
    pairs = [read(folder/"rounds.json") for folder in groups]
    assert len({row["artifact_bytes"] for pair in pairs for row in pair})==1
    rows = []
    for pair in pairs:
        assert all(item["cache"]=="clear" for item in pair)
        values = {item["variant"]:item["timing"]["elapsed_s"] for item in pair}
        rows.append(dict(**values, ran_first=pair[0]["variant"],
                         speedup_percent=100*(1-values["candidate"]/values["control"])))
    by_order={variant:[row["speedup_percent"] for row in rows if row["ran_first"]==variant]
              for variant in ("control","candidate")}
    averages={variant:statistics.mean(row[variant] for row in rows) for variant in by_order}
    stats = dict(
        pairs=rows, averages_s=averages,
        medians_s={variant:statistics.median(row[variant] for row in rows) for variant in by_order},
        mean_paired_speedup_percent=statistics.mean(row["speedup_percent"] for row in rows),
        sd_paired_speedup_percent=statistics.stdev(row["speedup_percent"] for row in rows),
        order_mean_speedup_percent={variant:statistics.mean(gains) for variant,gains in by_order.items()},
    )
    stats["order_balanced_speedup_percent"]=statistics.mean(stats["order_mean_speedup_percent"].values())
    base.write_json(output/f"{arch}-cold-ab.json",stats)


def parent():
    plan=build_plan()
    sources=source_map()
    for arch, variants in sources.items():
        for directory in variants.values():
            manifest=read(directory/"manifest.json")
            asset=manifest["assets"][arch]
            base.verify_kernel_files(directory/"assets"/arch,asset)
            assert base.sha256(Path(asset["qemu"]))==asset["qemu_sha256"]
            assert asset["smp"]==base.TARGETS[arch][1] and asset["memory"]=="8G"
    state("experiment","preparing")
    with ThreadPoolExecutor(max_workers=3) as pool:
        jobs=[pool.submit(fixture,lane,sources[lane["arch"]]) for lane in plan]
        plan=[job.result() for job in jobs]
    assert len({(lane["image"]["device"],lane["image"]["inode"]) for lane in plan})==len(plan)
    base.write_json(output/"plan.json",plan)
    state("experiment","running")
    active={}
    for lane in plan:
        name=lane["name"]
        cpus=",".join(map(str,lane["cpus"]))
        command=["taskset","--cpu-list",cpus,"python3",str(Path(__file__).resolve()),name]
        with (output/f"{name}.stdout").open("xb") as stream:
            child=subprocess.Popen(command,cwd=root,stdin=subprocess.DEVNULL,stdout=stream,
                                   stderr=subprocess.STDOUT)
        active[name]=child
    results={}
    while active:
        for name, child in tuple(active.items()):
            ret=child.poll()
            if ret is None:
                continue
            results[name]=ret
            del active[name]
        for arch in ("la64","rv64"):
            if all(results.get(f"{arch}-pair-{n}")==0 for n in (1,2,3)):
                if not (output/f"{arch}-cold-ab.json").exists():
                    summarize(arch)
        base.write_json(output/"supervisor-progress.json",dict(
            running={name:proc.pid for name,proc in active.items()}, results=results))
        if active:
            time.sleep(5)
    if any(results.values()):
        raise RuntimeError(results)
    pilot=read(output/"la64-cache-pilot"/"rounds.json")
    assert len({row["artifact_bytes"] for row in pilot})==1
    cold=[row["timing"]["elapsed_s"] for row in pilot if row["cache"]=="clear"]
    retained=next(row["timing"]["elapsed_s"] for row in pilot if row["cache"]=="keep")
    base.write_json(output/"la64-cache-pilot.json",dict(
        rounds=pilot, mean_cleared_s=statistics.mean(cold), retained_s=retained,
        retained_vs_mean_cleared_percent=100*(1-retained/statistics.mean(cold))))
    state("experiment","complete")


if __name__=="__main__":
    label=sys.argv[1] if len(sys.argv)==2 else "experiment"
    try:
        if label=="experiment":
            parent()
        else:
            run_lane(label)
    except Exception as error:
        state(label,"failed",error=f"{type(error).__name__}: {error}")
        raise
