from pathlib import Path
import importlib.util,json,socket
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
path=ROOT/'venuos/logs/linux-comparison-rv12-20261127/run.py'
spec=importlib.util.spec_from_file_location('control_reference_driver',path);driver=importlib.util.module_from_spec(spec);spec.loader.exec_module(driver)
driver.OUT=HERE/'control-debug';driver.OUT.mkdir()
plan=json.loads((path.parent/'plan.json').read_text())
source=HERE/'control';saved=json.loads((source/'manifest.json').read_text())
plan['inputs']['rv64']['venuos']=dict(directory=str(source),manifest=saved)
base=driver.base;original=base.run_round
with socket.socket() as probe:probe.bind(('127.0.0.1',0));port=probe.getsockname()[1]
def observed(output,manifest,arch,number,timeout,**kwargs):
 qemu=list(kwargs['qemu_command']);i=qemu.index('-cpu')+1;assert qemu[i]=='rv64';qemu[i]+=',svvptc=off';qemu+=['-gdb',f'tcp:127.0.0.1:{port}'];kwargs['qemu_command']=qemu
 manifest.update(svvptc='off',instrumented=True,measurement='pre-Svvptc frozen control with GDB exception observer; diagnostic, excluded from performance samples')
 base.write_json(output/'manifest.json',manifest)
 base.write_json(HERE/'control-gdb.json',dict(port=port,elf=str(source/'assets/rv64/starryos'),elf_sha256=saved['assets']['rv64']['kernel_sha256']['starryos']))
 return original(output,manifest,arch,number,timeout,**kwargs)
base.run_round=observed
base.write_json(driver.OUT/'plan.json',dict(inputs=plan['inputs'],expected_placement=plan['expected_placement'],source_driver=str(path),source_driver_sha256=base.sha256(path),wrapper_sha256=base.sha256(Path(__file__)),scope='one diagnostic run of exact frozen pre-feature kernel; GDB observer; no native timing claim'))
row=driver.run_one(plan,dict(arch='rv64',variant='venuos',round=1))
base.write_json(driver.OUT/'result.json',row)
print(json.dumps(row),flush=True)
