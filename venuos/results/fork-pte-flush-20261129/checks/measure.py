from pathlib import Path
import copy,datetime,importlib,json,os,platform,shlex,statistics,subprocess,sys
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
sys.path.insert(0,str(ROOT/'venuos/scripts'))
base=importlib.import_module('buildstorm-baseline');cold=importlib.import_module('run-frozen-buildstorm')
base.TARGETS={'rv64':(base.TARGETS['rv64'][0],12,'riscv64')}
def stamp():return datetime.datetime.now().astimezone().isoformat()
def run_one(output, source, mode, expected_placement, variant):
    output.mkdir()
    manifest = copy.deepcopy(json.loads((source / "manifest.json").read_text()))
    asset = manifest["assets"]["rv64"]
    frozen = source / "assets/rv64"
    base.verify_kernel_files(frozen, asset)
    for key in ("qemu", "image"):
        cold.check_hash(Path(asset[key]), asset[key + "_sha256"])
    image = output / "rootfs.img"
    subprocess.run(["cp", "--reflink=auto", "--sparse=always", "--", asset["image"], str(image)], check=True)
    cold.check_hash(image, asset["image_sha256"])
    asset.update(image=str(image), smp=12, memory="8G")
    (output / "assets").symlink_to(source / "assets", target_is_directory=True)
    manifest.update(
        affinity_mode="qmp-vcpu", requested_node=1, official_workload=True,
        guest_command="/bin/sh /glibc/buildstorm_testcode.sh", instrumented=False,
        measurement="fork-child-leaf-flush; official QEMU; diagnostic 12 vCPUs, 8 GiB",
        variant=variant,
        svvptc=mode, frozen_input=str(source),
        frozen_manifest_sha256=base.sha256(source / "manifest.json"),
    )
    args = [str(ROOT / "venuos/scripts/run-qemu.sh"), "--arch", "rv64",
            "--image", str(image), "--kernel-bin", str(frozen / "starryos.bin"),
            "--initrd", str(frozen / "starryos.initramfs.cpio"),
            "--smp", "12", "--mem", "8G", "--dry-run"]
    command = shlex.split(subprocess.check_output(args, cwd=ROOT, text=True))
    assert command[0] == asset["qemu"], "unexpected QEMU override"
    command += ["-L", "/home/wzy/opt/qemu-10.0.2/share/qemu"]
    assert "-plugin" not in command and "-gdb" not in command
    index = command.index("-cpu") + 1
    assert command[index] == "rv64"
    command[index] += ",svvptc=" + mode
    base.write_json(output / "manifest.json", manifest)
    with image.open("r+b") as stream, cold.residency_probe(stream) as probe:
        cold.cool_private_disk(stream, probe, output)
        result = base.run_round(output, manifest, "rv64", 1, 7200, qemu_command=command)
    base.verify_kernel_files(frozen, asset)
    cold.check_hash(image, asset["image_sha256"])
    cold.check_hash(Path(asset["qemu"]), asset["qemu_sha256"])
    affinity = json.loads((output / "rv64-1/affinity.json").read_text())
    placement = {key: affinity[key] for key in expected_placement}
    if placement != expected_placement:
        raise RuntimeError("physical placement differs from the twelve-core reference")
    console = (output / "rv64-1/console.log").read_text(errors="replace").replace("\r", "")
    expected = "enabled" if mode == "on" else "disabled"
    line = "RISC-V Svvptc new-PTE visibility: " + expected
    if not result["ok"] or console.count(line + "\n") != 1:
        raise RuntimeError("official workload or firmware capability selection failed")
    return dict(variant=variant, mode=mode, result=result, placement=placement, directory=str(output), finished=stamp())


def main():
 subprocess.run(['python3',str(HERE/'prepare-clone3.py')],cwd=ROOT,check=True)
 command=['cargo','xtask','starry','test','qemu','--build-config','venuos/configs/build-riscv64-qemu-fork-defer-flush.toml','--qemu-config',str(HERE/'clone3-qemu.toml'),'--rootfs',str(HERE/'clone3-rootfs.img'),'--fixed-elf',str(HERE/'candidate/assets/rv64/starryos')]
 base.write_json(HERE/'clone3-runtime-command.json',dict(command=command,scope='Existing raw clone3 private-MM case before native timing.'))
 with (HERE/'clone3-runtime.log').open('w') as log:subprocess.run(command,cwd=ROOT,stdout=log,stderr=subprocess.STDOUT,check=True)
 text=(HERE/'clone3-runtime.log').read_text(errors='replace')
 assert 'FORK_CLONE3_PASS' in text and 'TEST PASSED' in text and 'STARRY_SYSTEM_TEST_SUMMARY: total=1 passed=1 failed=0' in text
 base.write_json(HERE/'clone3-runtime-result.json',dict(passed=True,command=command,source='test-suit/starryos/qemu/system/bugfix-clone3-badsize/src/main.c',source_sha256=base.sha256(ROOT/'test-suit/starryos/qemu/system/bugfix-clone3-badsize/src/main.c')))
 linux_source=ROOT/'venuos/logs/linux-comparison-rv12-20261127/inputs/linux-rv64'
 linux_manifest=json.loads((linux_source/'manifest.json').read_text());base.verify_kernel_files(linux_source/'assets/rv64',linux_manifest['assets']['rv64'])
 image=HERE/'clone3-rootfs.img';image_sha=base.sha256(image)
 linux_command=[str(ROOT/'venuos/scripts/run-qemu.sh'),'--arch','rv64','--kernel','linux','--kernel-bin',str(linux_source/'assets/rv64/linux.kernel'),'--image',str(image),'--smp','4','--mem','512M','--append','root=/dev/vda rw console=ttyS0,115200 earlycon init=/bin/sh','--cmd','/usr/bin/starry-test-suit/clone3-badsize; rc=$?; echo FORK_CLONE3_LINUX_RC=$rc; poweroff -f','--wait','20','--timeout','80','--log',str(HERE/'clone3-linux-console.log')]
 linux_env=os.environ.copy();linux_env['QEMU_BIN_DIR']=str(HERE/'qemu-bin')
 base.write_json(HERE/'clone3-linux-command.json',dict(command=linux_command,env_overrides=dict(QEMU_BIN_DIR=str(HERE/'qemu-bin')),kernel_sha256=linux_manifest['assets']['rv64']['kernel_sha256'],rootfs_sha256=image_sha))
 with (HERE/'clone3-linux.log').open('w') as log:subprocess.run(linux_command,cwd=ROOT,env=linux_env,stdout=log,stderr=subprocess.STDOUT,check=True)
 linux_text=(HERE/'clone3-linux-console.log').read_text(errors='replace').replace('\r','')
 assert '\nTEST PASSED\n' in linux_text and '\nFORK_CLONE3_LINUX_RC=0\n' in linux_text
 cold.check_hash(image,image_sha)
 base.write_json(HERE/'clone3-linux-result.json',dict(passed=True,command=linux_command,scope='Same unchanged static RV64 clone3 private-MM regression binary and private image on Linux 6.12.116; separate from native performance timing.'))
 output=HERE/'timing';output.mkdir()
 sources=dict(control=ROOT/'venuos/logs/svvptc-support-20261129/candidate',candidate=HERE/'candidate')
 reference=ROOT/'venuos/results/buildstorm-linux-20261127.json'
 placement=next(r['placement'] for r in json.loads(reference.read_text())['runs'] if r['arch']=='la64')
 firmware=Path('/home/wzy/opt/qemu-10.0.2/share/qemu/opensbi-riscv64-generic-fw_dynamic.bin')
 plan=dict(started=stamp(),driver_sha256=base.sha256(Path(__file__)),sources={k:dict(directory=str(p),manifest_sha256=base.sha256(p/'manifest.json')) for k,p in sources.items()},firmware=str(firmware),firmware_sha256=base.sha256(firmware),expected_placement=placement,dependencies={n:base.sha256(ROOT/'venuos/scripts'/n) for n in ['buildstorm-baseline.py','run-frozen-buildstorm.py','qemu_pinning.py','run-qemu.sh']},schedule=[dict(variant=v,round=n) for n in range(1,4) for v in (('control','candidate') if n%2 else ('candidate','control'))],scope='Fixed official QEMU and original disk; Svvptc on in every run. Three interleaved pairs. No plugins/GDB/builds/concurrent VMs.')
 base.write_json(output/'plan.json',plan);rows=[]
 try:
  for item in plan['schedule']:
   base.write_json(output/'status.json',dict(state='running',item=item,completed=len(rows),updated=stamp(),pid=os.getpid()))
   source=sources[item['variant']];cold.check_hash(source/'manifest.json',plan['sources'][item['variant']]['manifest_sha256'])
   cold.check_hash(firmware,plan['firmware_sha256'])
   print(stamp(),'START',item,flush=True)
   row=run_one(output/('{variant}-{round}'.format(**item)),source,'on',placement,item['variant']);row['round']=item['round'];rows.append(row)
   cold.check_hash(firmware,plan['firmware_sha256'])
   base.write_json(output/'completed.json',rows);print(stamp(),'FINISH',item,row['result'],flush=True)
  samples={v:[r['result']['elapsed_s'] for r in rows if r['variant']==v] for v in sources}
  assert all(len(x)==3 for x in samples.values());medians={v:statistics.median(x) for v,x in samples.items()}
  base.write_json(output/'comparison.json',dict(samples_s=samples,medians_s=medians,saved_s=medians['control']-medians['candidate'],time_reduction_percent=100*(1-medians['candidate']/medians['control'])))
  base.write_json(output/'status.json',dict(state='complete',completed=len(rows),updated=stamp()))
 except BaseException as error:
  base.write_json(output/'status.json',dict(state='failed',completed=len(rows),error=repr(error),updated=stamp()));raise
if __name__=='__main__':main()
