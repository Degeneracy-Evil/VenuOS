from pathlib import Path
import gzip,hashlib,json,shutil,statistics
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
OUT=ROOT/'venuos/results/svvptc-20261129'
read=lambda p:json.loads(p.read_text())
sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
assert read(HERE/'after-resume-state.json')['state']=='complete'
TIMING=HERE/'timing-continuation'
rows=read(TIMING/'completed.json');assert len(rows)==6 and all(r['result']['ok'] for r in rows)
comparison=read(TIMING/'comparison.json')
current_linux=read(HERE/'linux-current/result.json');assert current_linux['result']['ok']
reference=read(ROOT/'venuos/results/buildstorm-linux-20261127.json')
rv12path=ROOT/'venuos/logs/linux-comparison-rv12-20261127/comparison.json'
rv12=read(rv12path)['rv64']
samples={mode:[r['result']['elapsed_s'] for r in rows if r['mode']==mode] for mode in ('off','on')}
assert all(len(values)==3 for values in samples.values())
medians={mode:statistics.median(values) for mode,values in samples.items()}
assert medians==comparison['medians_s']
profile=read(HERE/'count-full-on/summary.json');assert profile['result']['ok']
OUT.mkdir(parents=True)
def copy(source,target):
 target=OUT/target;target.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(source,target)
def selected(source,target,names):
 for name in names:
  path=source/name
  if path.is_file():copy(path,Path(target)/name)
selected(HERE,'checks',['parser-red-test.log','std-final.log','clippy-final.log','cpu-paging-final-on.log','mm-transition-default-final-on.log','mm-transition-competition-off.log','mm-transition-competition-on.log','mm-count-off.log','mm-count-on.log','mm-count-summary.json','mm-counts-off.json','mm-counts-on.json','validation-state.json','runtime-state.json','competition-runtime-state.json','qemu-invocations.jsonl','private-cache-default-off.log','private-cache-competition-off.log','private-cache-competition-on.log','private-cache-runtime-result.json','treatment-audit.json','seams-final.log'])
selected(HERE,'drivers',['validate.py','runtime.py','finish-runtime.py','count-short.py','count-full.py','linux-current.py','measure.py','analyze-counts.py','archive.py','after-resume.py','private-cache-runtime.py','control-debug.py','gdb-watch.py','profile_observer.py','profile-gdb-watch.py','profile-gdb-watch-retry.py','competition-private-cache.toml','audit-treatment.py','official-guest-script.sh','diagnostic-guest-script.sh','competition-mm.toml','count-mm-off.toml','count-mm-on.toml'])
copy(HERE/'qemu-bin/qemu-system-riscv64','drivers/qemu-system-riscv64')
copy(ROOT/'venuos/logs/linux-comparison-rv12-20261127/run.py','drivers/linux-reference-run.py')
selected(HERE/'candidate','inputs/candidate',['manifest.json','production.patch','working-tree.patch'])
selected(HERE/'control','inputs/control',['manifest.json','production.patch','working-tree.patch'])
selected(HERE/'host-tools','checks/host-tools',['input.json'])
selected(TIMING,'timing',['plan.json','completed.json','comparison.json','status.json','continuation.json','failed-attempts.json'])
selected(HERE/'timing','timing/first-attempt',['plan.json','completed.json','status.json'])
failures=read(TIMING/'failed-attempts.json')
for failure in failures:
 source=Path(failure['directory']);target=Path('timing/failed-attempts')/source.name
 for path in source.glob('*.json'):copy(path,target/path.name)
 selected(source/'rv64-1',target/'rv64-1',['cmd.txt','guest-command.txt','judge.txt','console.log','host.tsv','affinity.json','result.json'])
selected(HERE/'control-debug','control-diagnostic',['plan.json','result.json'])
selected(HERE/'control-debug/rv64-venuos-1','control-diagnostic/run',['manifest.json','status.json'])
selected(HERE/'control-debug/rv64-venuos-1/rv64-1','control-diagnostic/run/rv64-1',['cmd.txt','guest-command.txt','judge.txt','console.log','host.tsv','affinity.json','result.json'])
selected(HERE,'control-diagnostic',['control-gdb.json','control-gdb-mapping.json','control-gdb.log'])
for row in rows:
 source=Path(row['directory']);target=Path('timing')/source.name
 selected(source,target,['manifest.json','status.json','cold-audit.json','disk-cold.json','residency.json','cooling.json'])
 for name in ('*.json','*.txt','*.log','*.tsv'):
  for path in source.glob(name):
   if path.is_file():copy(path,target/path.name)
 selected(source/'rv64-1',target/'rv64-1',['cmd.txt','guest-command.txt','judge.txt','console.log','host.tsv','affinity.json','result.json'])
linux_dir=Path(current_linux['directory'])
selected(HERE/'linux-current','linux-current',['plan.json','result.json'])
selected(linux_dir,'linux-current/run',['manifest.json','status.json','cooling.json'])
for path in linux_dir.glob('*.json'):copy(path,Path('linux-current/run')/path.name)
selected(linux_dir/'rv64-1','linux-current/run/rv64-1',['cmd.txt','guest-command.txt','judge.txt','console.log','host.tsv','affinity.json','result.json'])
selected(HERE/'count-full-on','count-full-on',['manifest.json','mmu-counts.json','summary.json','status.json','cooling.json','fatal-observer.json'])
selected(HERE/'count-full-on/rv64-1','count-full-on/rv64-1',['cmd.txt','guest-command.txt','judge.txt','console.log','host.tsv','affinity.json','result.json'])
selected(HERE,'analysis',['count-site-analysis.json','count-sites-addr2line.txt','profile-gdb.json','profile-gdb-mapping.json','profile-gdb.log','profile-gdb-console.log','profile-sigbus-paused.json','profile-gdb-output.log','profile-error-origins.jsonl','profile-observer-retry.json','profile-gdb-retry.log','profile-gdb-retry-console.log','profile-gdb-console.log.initial','profile-gdb.log.initial'])
prior=ROOT/'venuos/results/tlb-20261129'
selected(prior,'counter/prior-full-off',['mmu-venuos-mmu-counts.json','mmu-venuos-summary.json','mmu-venuos-manifest.json','mmu-venuos-cmd.txt','mmu-venuos-guest-command.txt','mmu-venuos-result.json','mmu-venuos-affinity.json'])
for source,target in [(HERE/'kernel-symbols.txt','analysis/kernel-symbols.txt.gz'),(HERE/'control-debug-symbols.txt','control-diagnostic/control-debug-symbols.txt.gz')]:
 target=OUT/target;target.parent.mkdir(parents=True,exist_ok=True);target.write_bytes(gzip.compress(source.read_bytes(),mtime=0))
selected(ROOT/'venuos/logs/timer-sstc-20261127/counting/rv64-1/probe','counter/markers',['count-begin','count-end','begin.text','end.text'])
old=ROOT/'venuos/logs/mmu-instructions-20261129'
selected(old,'counter',['plugin.c','calibration.S','calibration-counts.json','calibration-validation.json','caller-calibration-validation.json'])
historical=dict(linux_rv12=rv12['variants']['linux'],venuos_la12=reference['summary']['la64']['variants']['venuos'],sstc=read(ROOT/'venuos/logs/timer-sstc-20261127/timing/comparison.json'),source_sha256={str(path.relative_to(ROOT)):sha(path) for path in [rv12path,ROOT/'venuos/results/buildstorm-linux-20261127.json',ROOT/'venuos/logs/timer-sstc-20261127/timing/comparison.json']})
(OUT/'historical-reference.json').write_text(json.dumps(historical,indent=2)+'\n')
references={'linux_rv12_historical_median':historical['linux_rv12']['median_s'],'venuos_la12_historical_median':historical['venuos_la12']['median_s'],'linux_rv12_current_single':current_linux['result']['elapsed_s']}
summary=dict(failed_attempts=failures,native_attempt_counts={mode:dict(successful=3,failed=sum(f['mode']==mode for f in failures)) for mode in ('off','on')},source_commit=read(HERE/'candidate/manifest.json')['commit'],shape='diagnostic RV64 12 vCPUs, 8 GiB; official RV64 stays 8 vCPUs',samples_s=samples,medians_s=medians,ranges_s={m:[min(v),max(v)] for m,v in samples.items()},time_reduction_s=medians['off']-medians['on'],time_reduction_percent=comparison['time_reduction_percent'],speedup=comparison['speedup'],paired_reductions_s=[next(r['result']['elapsed_s'] for r in rows if r['round']==i and r['mode']=='off')-next(r['result']['elapsed_s'] for r in rows if r['round']==i and r['mode']=='on') for i in range(1,4)],references_s=references,gaps_after={key:dict(extra_s=medians['on']-value,extra_percent=100*(medians['on']/value-1)) for key,value in references.items()},counter=dict(short=read(HERE/'mm-count-summary.json'),full_on=profile),scope_notes=['One optimization-disabled native attempt failed with rustc SIGBUS; root cause remains unestablished, and statistics are conditional on successful builds.','Causal gain uses the same frozen candidate with only svvptc CPU property changed.','Linux current is one sample, not a three-sample median; historical references retain their three-sample ranges.','Native timing uses unchanged official disk/script with no plugin; instruction profiles use a separate diagnostic image and are excluded from timing.','Counts cover kernel PCs only, not OpenSBI; instruction operands are classified by encoding.','Frozen source_worktree.dirty describes the Rust production patch in this driver; documentation and measurement scripts had other working-tree changes.'])
(OUT/'summary.json').write_text(json.dumps(summary,indent=2)+'\n')
compressed={}
for path in sorted(OUT.rglob('*')):
 if not path.is_file() or path.suffix=='.gz':continue
 if '.log' in path.name or path.name in ('judge.txt','working-tree.patch','count-sites-addr2line.txt'):
  relative=str(path.relative_to(OUT));raw=path.read_bytes();target=path.with_name(path.name+'.gz')
  assert not target.exists()
  target.write_bytes(gzip.compress(raw,mtime=0))
  compressed[relative]=dict(path=str(target.relative_to(OUT)),uncompressed_sha256=sha(path),uncompressed_bytes=len(raw))
  path.unlink()
(OUT/'compression-index.json').write_text(json.dumps(compressed,indent=2)+'\n')
files={str(path.relative_to(OUT)):sha(path) for path in sorted(OUT.rglob('*')) if path.is_file() and path.name!='sha256.json'}
(OUT/'sha256.json').write_text(json.dumps(files,indent=2)+'\n')
print(json.dumps(summary,indent=2))
