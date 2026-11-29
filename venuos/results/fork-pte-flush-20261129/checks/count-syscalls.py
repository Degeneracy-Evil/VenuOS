from pathlib import Path
import argparse,copy,importlib,json,os,shlex,subprocess,sys
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
sys.path.insert(0,str(ROOT/'venuos/scripts'))
base=importlib.import_module('buildstorm-baseline');cold=importlib.import_module('run-frozen-buildstorm')
base.TARGETS={'rv64':(base.TARGETS['rv64'][0],12,'riscv64')}
def main():
 parser=argparse.ArgumentParser();parser.add_argument('--system',choices=('venuos','linux'),required=True);parser.add_argument('--output',type=Path,required=True);args=parser.parse_args()
 calibration=Path(json.loads((HERE/'calibration-selected.json').read_text())['directory']);valid=json.loads((calibration/'result.json').read_text());assert valid['passed']
 plugin=calibration/'syscalls.so';assert base.sha256(plugin)==valid['plugin_sha256']
 firmware=Path('/home/wzy/opt/qemu-10.0.2/share/qemu/opensbi-riscv64-generic-fw_dynamic.bin');firmware_sha=base.sha256(firmware)
 site_dir=ROOT/'venuos/logs/mmu-instructions-20261129';site_plugin=site_dir/'mmu-instructions.so'
 site_validation=json.loads((site_dir/'caller-calibration-validation.json').read_text());assert site_validation['passed'] and base.sha256(site_plugin)==site_validation['plugin_sha256']
 exact=json.loads((site_dir/'calibration-validation.json').read_text());assert exact['actual']==exact['expected'] and exact['plugin_sha256']==base.sha256(site_plugin)
 source=HERE/'candidate';assert args.system=='venuos'
 saved=json.loads((source/'manifest.json').read_text());manifest=copy.deepcopy(saved);asset=manifest['assets']['rv64'];base.verify_kernel_files(source/'assets/rv64',asset)
 diagnostic=ROOT/'venuos/logs/timer-sstc-20261127/counting/rv64-1';original=diagnostic/'rootfs.img';digest=json.loads((diagnostic/'manifest.json').read_text())['assets']['rv64']['image_sha256'];cold.check_hash(original,digest)
 output=args.output.resolve();output.mkdir();(output/'assets').symlink_to(source/'assets',target_is_directory=True)
 image=output/'rootfs.img';subprocess.run(['cp','--reflink=auto','--sparse=always','--',str(original),str(image)],check=True);cold.check_hash(image,digest)
 asset.update(image=str(image),image_sha256=digest,smp=12,memory='8G')
 command=[str(ROOT/'venuos/scripts/run-qemu.sh'),'--arch','rv64','--image',str(image),'--smp','12','--mem','8G','--dry-run']
 if args.system=='linux':command+=['--kernel','linux','--kernel-bin',str(source/'assets/rv64/linux.kernel'),'--append','root=/dev/vda rw console=ttyS0,115200 earlycon init=/bin/sh']
 else:command+=['--kernel','starry','--kernel-bin',str(source/'assets/rv64/starryos.bin'),'--initrd',str(source/'assets/rv64/starryos.initramfs.cpio')]
 qemu=shlex.split(subprocess.check_output(command,cwd=ROOT,text=True));cold.check_hash(Path(qemu[0]),asset['qemu_sha256']);qemu[qemu.index('-cpu')+1]+=',svvptc=on';qemu+=['-L',str(firmware.parent)];qemu+=['-plugin',f'{plugin},out={output}/counts.json'];qemu+=['-plugin',f'{site_plugin},out={output}/sites.json']
 manifest.update(affinity_mode='qmp-vcpu',requested_node=1,measurement='syscalls-and-whole-guest-invalidation-count',instrumented=True,official_workload=True,guest_command='/bin/sh /venuos-arch-diagnostic.sh',frozen_input=str(source),plugin_sha256=base.sha256(plugin),plugin_source_sha256=base.sha256(ROOT/'venuos/experiments/sfence-model/syscalls.c'),driver_sha256=base.sha256(Path(__file__)),scope='Official QEMU; Svvptc enabled; clone parent return matching plus all privilege modes. Diagnostic elapsed time excluded from native comparisons.')
 manifest['firmware']=dict(path=str(firmware),sha256=firmware_sha)
 manifest['site_observer']=dict(plugin=str(site_plugin),plugin_sha256=base.sha256(site_plugin),source_sha256=base.sha256(site_dir/'plugin.c'),calibration_sha256=base.sha256(site_dir/'calibration-validation.json'),caller_calibration_sha256=base.sha256(site_dir/'caller-calibration-validation.json'),scope='High kernel PCs only; independent per-plugin marker callbacks may have a small cross-CPU window skew. Whole-guest totals remain in counts.json.')
 base.write_json(output/'manifest.json',manifest)
 with image.open('r+b') as stream,cold.residency_probe(stream) as probe:
  cold.cool_private_disk(stream,probe,output);result=base.run_round(output,manifest,'rv64',1,14400,qemu_command=qemu)
 assert result['ok']
 assert 'RISC-V Svvptc new-PTE visibility: enabled' in (output/'rv64-1/console.log').read_text(errors='replace')
 cold.check_hash(firmware,firmware_sha)
 data=json.loads((output/'counts.json').read_text());assert data['started'] and data['stopped'];assert len(data['cpus'])==12
 entries=sum(sum(r['count'] for r in cpu['syscalls'] if r['nr'] in (220,435)) for cpu in data['cpus'])
 returns=sum(cpu['returns'] for cpu in data['cpus']);assert entries==returns+data['pending']+data['collisions']
 for cpu in data['cpus']:assert sum(r['count'] for r in cpu['syscalls'])+cpu['overflow']==cpu['ecall_by_priv'][0]
 known_entries=sum(r['entries'] for r in data['clone_outcomes']);unknown=sum(cpu['clone3_unreadable']+cpu['clone3_short'] for cpu in data['cpus']);assert known_entries+unknown==entries
 complete=data['pending']==data['collisions']==0
 if complete:assert all(r['entries']==r['successes']+r['failures'] for r in data['clone_outcomes'])
 affinity=json.loads((output/'rv64-1/affinity.json').read_text());reference=json.loads((ROOT/'venuos/results/buildstorm-linux-20261127.json').read_text());placement=next(r['placement'] for r in reference['runs'] if r['arch']=='la64');assert {k:affinity[k] for k in placement}==placement
 base.verify_kernel_files(source/'assets/rv64',asset);cold.check_hash(image,digest);cold.check_hash(Path(qemu[0]),asset['qemu_sha256'])
 summary=dict(system=args.system,result=result,clone_entries=entries,clone_parent_returns=returns,clone_return_matching_complete=complete,clone3_unknown_flags=unknown,counts_sha256=base.sha256(output/'counts.json'),scope=manifest['scope'])
 sites=json.loads((output/'sites.json').read_text());assert sites['started'] and sites['stopped'] and sites['sites']
 for row in sites['sites']:
  assert len(row['cpus'])==12 and sum(row['cpus'])==row['count'] and sum(e['count'] for e in row['callers'])==row['count']
  for cpu in range(12):assert sum(e['count'] for e in row['callers'] if e['cpu']==cpu)==row['cpus'][cpu]
 summary['site_counts_sha256']=base.sha256(output/'sites.json');summary['site_observer_totals']={kind:sum(r['count'] for r in sites['sites'] if r['kind']==kind) for kind in ['satp_read','satp_write_instruction','sfence_global_all','sfence_global_page','sfence_asid_all','sfence_asid_page','fence_i']}
 base.write_json(output/'summary.json',summary);print(json.dumps(summary),flush=True)
if __name__=='__main__':main()

if __name__ == "__main__":
 subprocess.run(["python3",str(HERE/"linux-functional.py")],cwd=ROOT,check=True)
