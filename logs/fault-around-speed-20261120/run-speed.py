#!/usr/bin/env python3
"""Cold-cache, physically pinned paired timing for the optional fault-around candidate."""
from concurrent.futures import ThreadPoolExecutor
import importlib.util
import json
from pathlib import Path
import statistics
import subprocess
import sys
import time
import tomllib

OUT=Path(__file__).resolve().parent
ROOT=OUT.parents[2]
sys.path.insert(0,str(ROOT/'venuos/scripts'))
spec=importlib.util.spec_from_file_location('cache_matrix',ROOT/'venuos/logs/cache-order-20261120/run-cache-matrix.py')
matrix=importlib.util.module_from_spec(spec)
spec.loader.exec_module(matrix)
matrix.output=OUT
matrix.COLD_LIMIT_BYTES=0
original_watch=matrix.watch_phase


def watch(console,image,stop,samples):
    affinity=console.parent/'affinity.json'
    while not stop.wait(.2):
        if affinity.exists():
            placement=matrix.read(affinity)
            if placement.get('emulator_cpus'):
                matrix.os.sched_setaffinity(0,placement['emulator_cpus'])
                break
    original_watch(console,image,stop,samples)


matrix.watch_phase=watch


def clear_quiescent_cache(image):
    history=[]
    for attempt in range(20):
        with image.open('rb') as source:
            matrix.os.fdatasync(source.fileno())
            matrix.os.posix_fadvise(source.fileno(),0,0,matrix.os.POSIX_FADV_DONTNEED)
        remaining=matrix.cached_bytes(image)
        history.append(dict(attempt=attempt+1,resident_bytes=remaining))
        if remaining==0:
            break
        time.sleep(1)
    record=image.parent/f'cache-clear-{time.time_ns()}.json'
    matrix.base.write_json(record,dict(attempts=history,final_resident_bytes=remaining))
    if remaining>64*1024:
        raise RuntimeError(f'{image}: {remaining} bytes still resident after quiescent cache advice')
    return remaining


matrix.clear_cache=clear_quiescent_cache


def resume_lane(name):
    folder=OUT/name
    plan=matrix.read(folder/'plan.json')
    completed=matrix.read(folder/'rounds.json') if (folder/'rounds.json').exists() else []
    remaining=plan['rounds'][len(completed):]
    if not remaining:
        raise RuntimeError('no unfinished cache-preconditioned round')
    if (Path(remaining[0]['output'])/'la64-1').exists():
        raise RuntimeError('unfinished round already launched QEMU; inspect it separately')
    retry=name+'-retry'
    retry_folder=OUT/retry
    retry_folder.mkdir()
    matrix.base.write_json(folder/'pre-retry-status.json',matrix.read(OUT/f'{name}-status.json'))
    plan.update(name=retry,rounds=remaining)
    matrix.base.write_json(retry_folder/'plan.json',plan)
    matrix.run_lane(retry)
    completed+=matrix.read(retry_folder/'rounds.json')
    assert len(completed)==2
    matrix.base.write_json(folder/'rounds.json',completed)
    matrix.state(name,'complete',recovered_cache_precondition=True)


def fixture(number,cpus):
    lane=dict(name=f'la64-pair-{number}',arch='la64',node=0,cpus=cpus)
    folder=OUT/lane['name'];folder.mkdir()
    sources={key:OUT/f'prepared-{key}' for key in ('control','candidate')}
    manifests={key:matrix.read(path/'manifest.json') for key,path in sources.items()}
    configs={key:tomllib.loads((path/'build-config.toml').read_text()) for key,path in sources.items()}
    feature='starry-kernel/venuos-fault-around'
    assert set(configs['candidate']['features'])-set(configs['control']['features'])=={feature}
    assert not set(configs['control']['features'])-set(configs['candidate']['features'])
    for config in configs.values():
        assert not any('metrics' in flag for flag in config['features'])
    assert {k:v for k,v in configs['control'].items() if k!='features'}=={k:v for k,v in configs['candidate'].items() if k!='features'}
    assert manifests['control']['commit']==manifests['candidate']['commit']
    assets={key:manifest['assets']['la64'] for key,manifest in manifests.items()}
    for key in ('image','image_sha256','qemu','qemu_sha256','smp','memory'):
        assert assets['control'][key]==assets['candidate'][key]
    image=folder/'rootfs.img'
    original=Path(assets['control']['image'])
    subprocess.run(['cp','--reflink=auto','--sparse=always','--',str(original),str(image)],check=True)
    with image.open('r+b') as source:
        matrix.os.fdatasync(source.fileno())
    assert matrix.base.sha256(image)==assets['control']['image_sha256']
    stat=image.stat()
    assert (stat.st_dev,stat.st_ino)!=(original.stat().st_dev,original.stat().st_ino)
    lane['image']=dict(path=str(image),device=stat.st_dev,inode=stat.st_ino,size=stat.st_size,
                       sha256=assets['control']['image_sha256'],cached_after_hash=matrix.cached_bytes(image))
    order=('candidate','control') if number==2 else ('control','candidate')
    lane['rounds']=[]
    for index,variant in enumerate(order,1):
        run=folder/f'{index}-{variant}-clear';run.mkdir()
        manifest=manifests[variant].copy()
        asset=assets[variant].copy();asset['image']=str(image)
        manifest.update(assets={'la64':asset},frozen_from=str(sources[variant]),requested_node=0,
            measurement='fault-around-cold-cache-ab',official_workload=True,
            cache_precondition='clear',guest_command='/bin/sh /glibc/buildstorm_testcode.sh')
        (run/'assets').symlink_to(sources[variant]/'assets',target_is_directory=True)
        matrix.base.write_json(run/'manifest.json',manifest)
        lane['rounds'].append(dict(variant=variant,cache='clear',output=str(run)))
    matrix.base.write_json(folder/'plan.json',lane)
    return lane


def parent():
    matrix.state('experiment','preparing')
    old=matrix.read(ROOT/'venuos/logs/cache-order-20261120/plan.json')
    groups=[lane['cpus'] for lane in old if lane['arch']=='la64' and lane['name'].startswith('la64-pair-')]
    assert len(groups)==3 and len(set().union(*(set(group) for group in groups)))==sum(map(len,groups))
    for variant in ('control','candidate'):
        directory=OUT/f'prepared-{variant}'
        manifest=matrix.read(directory/'manifest.json')
        assert matrix.read(directory/'status.json')['state']=='prepared'
        matrix.base.verify_kernel_files(directory/'assets/la64',manifest['assets']['la64'])
        assert matrix.base.sha256(Path(manifest['assets']['la64']['qemu']))==manifest['assets']['la64']['qemu_sha256']
    with ThreadPoolExecutor(max_workers=3) as pool:
        plan=list(pool.map(lambda row:fixture(*row),enumerate(groups,1)))
    assert len({(lane['image']['device'],lane['image']['inode']) for lane in plan})==3
    matrix.base.write_json(OUT/'plan.json',plan)
    if not (OUT/'validation-ready.json').exists():
        raise RuntimeError('validation receipt is required before timing')
    matrix.state('experiment','running')
    active={}
    for lane in plan:
        name=lane['name']
        with (OUT/f'{name}.stdout').open('w') as log:
            child=subprocess.Popen(['taskset','--cpu-list',','.join(map(str,lane['cpus'])),
                'python3',str(Path(__file__).resolve()),name],cwd=ROOT,stdin=subprocess.DEVNULL,
                stdout=log,stderr=subprocess.STDOUT)
        active[name]=child
    results={}
    while active:
        for name,child in list(active.items()):
            code=child.poll()
            if code is not None:
                results[name]=code;del active[name]
        matrix.base.write_json(OUT/'supervisor-progress.json',dict(running={k:p.pid for k,p in active.items()},results=results))
        if active:
            time.sleep(5)
    if any(results.values()):
        raise RuntimeError(results)
    matrix.summarize('la64')
    matrix.state('experiment','complete')


if __name__=='__main__':
    name=sys.argv[1] if len(sys.argv)>1 else 'experiment'
    try:
        if name=='experiment':
            parent()
        elif len(sys.argv)>2 and sys.argv[2]=='resume':
            resume_lane(name)
        else:
            matrix.run_lane(name)
    except BaseException as error:
        matrix.state(name,'failed',error=repr(error))
        raise
