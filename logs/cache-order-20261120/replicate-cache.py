"""Repeat the final LA64 variant on the same backing inode and CPUs."""
from concurrent.futures import ThreadPoolExecutor
import importlib.util
import json
from pathlib import Path
import subprocess
import time

folder = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("matrix",folder/"run-cache-matrix.py")
matrix = importlib.util.module_from_spec(spec)
spec.loader.exec_module(matrix)


def repeat(pair,cache):
    previous_name=f"la64-pair-{pair}"
    name=f"la64-repeat-{pair}"
    deadline=time.monotonic()+7200
    while time.monotonic()<deadline:
        status=matrix.read(folder/f"{previous_name}-status.json")["state"]
        if status=="complete":
            break
        if status=="failed":
            raise RuntimeError(previous_name+" failed")
        time.sleep(5)
    else:
        raise TimeoutError(previous_name)
    prior=matrix.read(folder/previous_name/"plan.json")
    old=prior["rounds"][-1]
    variant=old["variant"]
    origin=Path(old["output"])
    history=matrix.read(folder/previous_name/"rounds.json")
    dest=folder/name
    dest.mkdir()
    new=dest/f"1-{variant}-{cache}"
    new.mkdir()
    manifest=matrix.read(origin/"manifest.json")
    manifest["cache_precondition"]=cache
    (new/"assets").symlink_to((origin/"assets").resolve(),target_is_directory=True)
    matrix.base.write_json(new/"manifest.json",manifest)
    prior.update(name=name,rounds=[dict(variant=variant,cache=cache,output=str(new))])
    matrix.base.write_json(dest/"plan.json",prior)
    cmd=["taskset","--cpu-list",",".join(map(str,prior["cpus"])),"python3",
         str(folder/"run-cache-matrix.py"),name]
    with (folder/f"{name}.stdout").open("xb") as stream:
        subprocess.run(cmd,cwd=matrix.root,stdin=subprocess.DEVNULL,stdout=stream,
                       stderr=subprocess.STDOUT,check=True)
    baseline=history[-1]
    result=matrix.read(dest/"rounds.json")[0]
    assert baseline["artifact_bytes"]==result["artifact_bytes"]
    assert baseline["variant"]==variant
    assert baseline["cache"]=="clear"
    elapsed=lambda row: row["timing"]["elapsed_s"]
    return dict(pair=pair,variant=variant,prior=baseline,repeat=result,
                speedup_percent=100*(1-elapsed(result)/elapsed(baseline)))


matrix.state("la64-repeats","waiting")
try:
    with ThreadPoolExecutor(max_workers=3) as pool:
        jobs=[pool.submit(repeat,pair,cache) for pair,cache in ((1,"keep"),(2,"keep"),(3,"clear"))]
        results=[job.result() for job in jobs]
    matrix.base.write_json(folder/"la64-repeats.json",results)
    matrix.state("la64-repeats","complete")
except Exception as error:
    matrix.state("la64-repeats","failed",error=f"{type(error).__name__}: {error}")
    raise
