from pathlib import Path
import importlib.util,json,os
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
assert json.loads((Path(os.environ.get('VENUOS_TIMING_DIR',str(HERE/'timing')))/'status.json').read_text())['state']=='complete'
path=ROOT/'venuos/logs/linux-comparison-rv12-20261127/run.py'
spec=importlib.util.spec_from_file_location('rv12_reference_driver',path);driver=importlib.util.module_from_spec(spec);spec.loader.exec_module(driver)
driver.OUT=HERE/'linux-current';driver.OUT.mkdir()
reference=path.parent/'plan.json';plan=json.loads(reference.read_text())
base=driver.base;original=base.run_round
def selected(output,manifest,arch,number,timeout,**kwargs):
    qemu=list(kwargs['qemu_command']);i=qemu.index('-cpu')+1;assert qemu[i]=='rv64';qemu[i]+=',svvptc=on';kwargs['qemu_command']=qemu
    manifest['svvptc']='on';manifest['measurement']='contemporaneous Linux RV64 12-core single sample; historical three-sample reference retained'
    base.write_json(output/'manifest.json',manifest)
    return original(output,manifest,arch,number,timeout,**kwargs)
base.run_round=selected
base.write_json(driver.OUT/'plan.json',dict(pid=os.getpid(),reference=str(reference),reference_sha256=base.sha256(reference),driver_sha256=base.sha256(path),wrapper_sha256=base.sha256(Path(__file__)),inputs=plan['inputs'],expected_placement=plan['expected_placement'],scope='one current Linux sample after six serial Venuos samples; not a three-sample median'))
row=driver.run_one(plan,dict(arch='rv64',variant='linux',round=1))
assert row['result']['ok']
base.write_json(driver.OUT/'result.json',row)
