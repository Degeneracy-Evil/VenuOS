from pathlib import Path
import hashlib,json,shlex,subprocess,tomllib
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
read=lambda p:json.loads(p.read_text());sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
assert read(HERE/'pipeline-state.json')['state']=='complete'
manifest=read(HERE/'candidate/manifest.json')
paths=manifest['source_worktree']['production_paths']
patch=subprocess.check_output(['git','diff','HEAD','--',*paths],cwd=ROOT)
assert hashlib.sha256(patch).hexdigest()==manifest['source_worktree']['production_patch_sha256']==sha(HERE/'candidate/working-tree.patch')
assert sha(ROOT/'venuos/configs/build-riscv64-qemu-fork-defer-flush.toml')==manifest['build_config']['sha256']==sha(HERE/'candidate/build-config.toml')
control=tomllib.loads((HERE/'control-build-config.toml').read_text());candidate=tomllib.loads((HERE/'candidate/build-config.toml').read_text());candidate['features'].remove('starry-kernel/venuos-fork-defer-flush');assert control==candidate
for p,digest in read(HERE/'source-audit.json')['files'].items():assert sha(ROOT/p)==digest,p
plan=read(HERE/'timing/plan.json');rows=read(HERE/'timing/completed.json');assert len(rows)==6 and all(r['result']['ok'] for r in rows)
normalized=[]
for r in rows:
 directory=Path(r['directory']);native=read(directory/'manifest.json');asset=native['assets']['rv64'];source=Path(plan['sources'][r['variant']]['directory']);source_manifest=read(source/'manifest.json')
 assert asset['kernel_sha256']==source_manifest['assets']['rv64']['kernel_sha256']
 assert asset['qemu_sha256']=='fd06fc48621ee070a0ab32425c636616a3da7e5e2c875012f3b02ab57a694704'
 assert asset['image_sha256']=='d74e436522f5946ca17280a7a25f17dbb6604b71fe675bb8a021ce8e849b334c'
 assert read(directory/'cache-precondition.json')['remaining_bytes']==0
 command=shlex.split((directory/'rv64-1/cmd.txt').read_text());assert '-plugin' not in command and '-gdb' not in command
 for flag,value in [('-cpu','rv64,svvptc=on'),('-m','8G'),('-smp','12')]:assert command[command.index(flag)+1]==value
 for flag,name in [('-kernel','starryos.bin'),('-initrd','starryos.initramfs.cpio')]:
  index=command.index(flag)+1;assert command[index]==str(source/'assets/rv64'/name);command[index]='<frozen-'+name+'>'
 index=command.index('--report')+1;command[index]='<affinity-report>'
 index=command.index('-drive')+1;assert str(directory/'rootfs.img') in command[index];command[index]=command[index].replace(str(directory/'rootfs.img'),'<private-disk>')
 normalized.append(command)
assert all(command==normalized[0] for command in normalized)
assert read(HERE/'counts/summary.json')['clone_return_matching_complete']
assert read(HERE/'linux-functional-result.json')['state']=='complete'
result=dict(passed=True,production_patch_sha256=sha(HERE/'candidate/working-tree.patch'),six_native_commands_match_after_normalizing_frozen_kernel_paths_and_private_output_paths=True,all_native_svvptc_on=True,config_only_difference='starry-kernel/venuos-fork-defer-flush',source_audit_matches=True,raw_launch_status_note='Per-run status.json retains launcher metadata; judge/results/completed.json and pipeline-state.json establish completed success.')
(HERE/'final-audit.json').write_text(json.dumps(result,indent=2)+'\n');print(json.dumps(result,indent=2))
