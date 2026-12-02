from pathlib import Path
import ast,hashlib,json,re,subprocess
ROOT=Path('/home/wzy/Venuos');D=ROOT/'venuos/logs/fault-publication-20261130';LA=ROOT/'venuos/logs/la64-mprotect-20261130'
def read(p):return json.loads(p.read_text())
def write(p,d):p.write_text(json.dumps(d,indent=2,ensure_ascii=False)+'\n')
state=read(D/'validation-state.json');assert state['state']=='complete'
assert len(state['steps'])==3 and all(x['returncode']==0 for x in state['steps'])
clippy=(D/'clippy.log').read_text(errors='replace');assert 'all clippy checks passed' in clippy
checks=re.findall(r'^ok: starry-kernel \(',clippy,re.M);assert len(checks)==168,len(checks)
ktests={}
for arch,number,base in [('riscv64',253,D),('loongarch64',256,LA)]:
 text=(D/('ktest-'+arch+'.log')).read_text(errors='replace')
 assert f'AXTEST_SUMMARY pass={number} fail=0 skip=0 total={number}' in text and 'AXTEST_SUITE_OK' in text
 actual=read(base/'checks/qemu-actual.json');args=actual['args'];assert args[args.index('-smp')+1]=='4' and args[args.index('-m')+1]=='512M'
 assert not set(args)&{'-gdb','-plugin','-icount'} and any('snapshot=on' in x for x in args)
 ktests[arch]=dict(passed=number,failed=0,skipped=0,qemu=actual['qemu'],qemu_sha256=actual['sha256'])
summary=read(D/'summary.json');assert len(summary['launches'])==20 and len(summary['profiles'])==2
assert sum(len(r['samples_ms']) for r in summary['rows'])==522
assert read(LA/'summary.json')['passed'] and read(LA/'summary.json')['measurements']==306
assert read(D/'checks/immutability.json')['passed']
launch_dirs=[D/x['run'] for x in summary['launches']]+[Path(x['run']) for x in read(LA/'summary.json')['launches']]
for directory in launch_dirs:
 pin=read(directory/'affinity.json');assert [v['host_cpu'] for v in pin['vcpus']]==list(range(90,114,2))
 for thread in pin['threads']:
  assert set(thread['cpus']) <= set(list(range(90,114,2)) if thread['role']=='vcpu' else [114,116])
assert subprocess.check_output(['git','diff','HEAD','--','*.rs'],cwd=ROOT)==(D/'pin-candidate-formatted.patch').read_bytes()
result=dict(passed=True,native_vm_runs=27,native_measurements=828,diagnostic_vm_runs=2,functional_environments=4,functional_case_executions=12,kernel_tests=ktests,clippy_checks=len(checks),source_base='cc196f88511b785d170a715ee5e9dd0d853669b1',production_rust_files=['os/StarryOS/kernel/src/mm/aspace/backend/file.rs'],known_limitations=['File pin screening is grouped by source version; RV64 primary ranges overlap.','File index enum grows from 40 to 56 bytes; resident metadata overhead is not measured.','No new BuildStorm timing or SIGBUS diagnosis.'],validation_steps=state['steps'])
write(D/'checks/final-validation.json',result);write(LA/'checks/final-validation.json',result)
old=read(D/'decision.json');write(D/'screening-decision.json',old)
write(D/'decision.json',dict(outcome='retain_local_optimization_with_limits',screening=old,validation='checks/final-validation.json',layout='checks/type-layout.json',limitations=result['known_limitations']))
write(LA/'decision.json',dict(outcome='retain_opt_in_existing_feature',feature='starry-kernel/venuos-mprotect-unchanged',config='venuos/configs/build-loongarch64-qemu-mprotect-unchanged.toml',measurement='checks/summary.json',validation='checks/final-validation.json',scope='Ordinary same-permission request; real permission transitions are not optimized by this shortcut.'))
def replace(path,old,new):
 p=ROOT/path;s=p.read_text();assert s.count(old)==1,(path,old);p.write_text(s.replace(old,new))
replace('venuos/FAULT-PUBLICATION-20261130.md','这支持保留候选进入功能回归，而不是声称两架构每项小差额都有稳定收益。','结合已通过的功能回归，保留此次局部优化；两架构每项小差额并不因此都有稳定收益。')
replace('venuos/FAULT-PUBLICATION-20261130.md','内核 ktest 与 Clippy 的最终状态单列于验证归档，不以源码中已有测试或构建成功代替实际通过。','同一改动的内核 ktest 使用日常修复 QEMU、4 vCPU／512 MiB，RV64 通过 253 项、LA64 通过 256 项，均无失败或跳过。覆盖页面身份共享、evicting 拒绝、邻页取消保留其他发布者、保护失败回滚及部分大页拆分。`cargo xtask clippy --package starry-kernel` 的 168 项检查全部通过；实际命令、QEMU SHA 与汇总见 [最终验证](results/fault-publication-20261130/checks/final-validation.json)。')
replace('venuos/LA64-MPROTECT-20261130.md','实际通过项目入口执行后才记录通过。','相关程序已通过项目入口执行，新配置的 LA64 内核 ktest 也通过 256 项，零失败、零跳过。')
replace('venuos/LA64-MPROTECT-20261130.md','内核回滚与 Clippy 的实际最终状态由同一验证归档记录。','RV64／LA64 内核 ktest 分别通过 253／256 项，定向 Clippy 的 168 项检查全部通过，命令与汇总见 [最终验证](results/la64-mprotect-20261130/checks/final-validation.json)。')
# No code changes follow validation; final formatting and scope checks are read-only.
commands=[('rustfmt-file',['rustfmt','--edition','2024','--check','os/StarryOS/kernel/src/mm/aspace/backend/file.rs']),('seams',['venuos/scripts/check-seams.sh']),('diff-check',['git','diff','--check'])]
for label,cmd in commands:
 with (D/'checks'/(label+'.log')).open('w') as f:r=subprocess.run(cmd,cwd=ROOT,stdout=f,stderr=subprocess.STDOUT)
 assert r.returncode==0,(label,r.returncode)
for folder in ['fault-publication','la64-mprotect']:
 for p in (ROOT/'venuos/experiments'/folder).glob('*.py'):ast.parse(p.read_text(),filename=str(p))
write(D/'checks/final-static.json',dict(passed=True,commands=[c for _,c in commands],python_ast_scripts=7))
subprocess.run(['python3',str(D/'archive.py')],cwd=ROOT,check=True)
for name in ['FAULT-PUBLICATION-20261130.md','LA64-MPROTECT-20261130.md']:
 p=ROOT/'venuos'/name
 for link in re.findall(r'\]\(([^)]+)\)',p.read_text()):
  if '://' not in link:assert (p.parent/link.split('#')[0]).exists(),(name,link)
for name in subprocess.check_output(['git','ls-files','--others','--exclude-standard'],cwd=ROOT,text=True).splitlines():
 p=ROOT/name
 if p.suffix in ['.py','.md','.toml','.txt','.json','.rs']:
  assert all(l.rstrip()==l for l in p.read_text().splitlines()),name
print('FINAL_VALIDATION_ARCHIVE_AND_LINKS_OK',flush=True)
