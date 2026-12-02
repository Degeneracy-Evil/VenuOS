import argparse,importlib,json,sys,subprocess
from pathlib import Path
out=Path(__file__).resolve().parent
d=out.parent;root=d.parents[2]
sys.path[:0]=[str(root/'venuos/scripts'),str(root/'venuos/experiments/fault-plan')]
if not (d/'inode-sparse-product/production-memory.json').is_file():
    subprocess.run(['python3',str(d/'inode-sparse-product/production-memory.py')],check=True)
if not (d/'inode-sparse-product/assessment.json').is_file():
    subprocess.run(['bash',str(d/'inode-sparse-product/run.sh')],check=True)
base=importlib.import_module('buildstorm-baseline');screen=importlib.import_module('run-frozen-buildstorm');importlib.import_module('run').bind('120-143',1)
choice=sys.argv[1];assert choice in ('sparse64','fixed64')
selected=d/('inode-sparse' if choice=='sparse64' else 'inode-cap64')/'kernel'
prior=root/'venuos/logs/chen-team-merge-20261203/merged-rv64/frozen/manifest.json'
disk=root/'venuos/logs/chen-team-merge-20261203/merged-rv64/buildstorm-1/rootfs.img'
receipts={}
for arm,raw in [('control',d/'venuos'),('candidate',selected)]:
    identity=json.loads((raw/'frozen.json').read_text())
    source=out/f'frozen-{arm}'; target=source/'assets/rv64';target.parent.mkdir(parents=True,exist_ok=True)
    if not target.exists():target.symlink_to(raw)
    assert target.resolve()==raw.resolve()
    saved=json.loads(prior.read_text());asset=saved['assets']['rv64']
    assert saved['config_sha256']==identity['config_sha256'] and base.sha256(disk)==asset['image_sha256']
    meta={'commit':identity.get('source',identity.get('base_source')),'config_sha256':identity['config_sha256'],'assets':{'rv64':dict(asset,kernel_sha256=identity['assets'],image=str(disk))},'build_config':'venuos/configs/build-riscv64-qemu-private-read-around-minshall.toml','experimental_patch':identity.get('patch_sha256'),'kernel_kind':'starry'}
    assert meta['commit']=='b3c9a40b855abe88208d8c6a442fa6628a5ea56b'
    base.verify_kernel_files(target,meta['assets']['rv64'])
    base.write_json(source/'manifest.json',meta)
    where=out/f'pair1-{arm}'
    if not (where/'screen-result.json').exists():
        for attempt in range(1,4):
            if where.exists():
                assert not (where/'rv64-1').exists() and (where/'cache-precondition.json').is_file()
                assert json.loads((where/'cache-precondition.json').read_text())['remaining_bytes']>0
                where.rename(out/f'pair1-{arm}-cold-preflight-{attempt}')
            try:
                screen.run(argparse.Namespace(source=source,output=where,arch='rv64',node=1))
                break
            except RuntimeError as error:
                if 'private disk must begin with no resident host pages' not in str(error) or attempt==3:
                    raise
    result=json.loads((where/'screen-result.json').read_text())
    pl=json.loads((where/'rv64-1/affinity.json').read_text()); assert pl['node']==1 and pl['vcpu_cpus']==list(range(120,136,2))
    assert json.loads((where/'cache-precondition.json').read_text())['remaining_bytes']==0
    assert (where/'rootfs.img').stat().st_ino!=disk.stat().st_ino
    judged=where/'rv64-1/judge.txt';cases=json.loads(judged.read_text().splitlines()[-1])
    assert len(cases)==4
    serial=where/'rv64-1/console.log'
    matches=list(base.COMPILE.finditer(serial.read_text(errors='replace'))); assert len(matches)<=1
    receipts[arm]=dict(result,judge=cases,score=sum(row["score"] for row in cases),artifact_bytes=int(matches[0][3]) if matches else None,serial_sha256=base.sha256(serial),judge_sha256=base.sha256(judged))
    base.write_json(out/'results.json',dict(candidate=choice,arms=receipts,ratio=receipts['candidate']['elapsed_s']/receipts['control']['elapsed_s'] if len(receipts)==2 and all(x['ok'] and x['elapsed_s'] for x in receipts.values()) else None))
