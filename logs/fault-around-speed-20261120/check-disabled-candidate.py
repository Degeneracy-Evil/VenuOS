#!/usr/bin/env python3
"""Check that the same neighbour-mapping assertion fails with the candidate disabled."""
import difflib
import hashlib
import json
from pathlib import Path
import subprocess
import sys

ROOT=Path('/home/wzy/Venuos')
OUT=ROOT/'venuos/logs/fault-around-speed-20261120'
sys.path.insert(0,str(ROOT/'venuos/scripts'))
import qemu_pinning
path=ROOT/'os/StarryOS/kernel/src/mm/aspace/backend/cow.rs'
original=path.read_text()
name='fn private_cache_reads_fork_cow_and_truncate_retire_cache_owners()'
marker='        #[cfg(feature = "venuos-fault-around")]\n'
index=original.index(marker,original.index(name))
modified=original[:index]+original[index+len(marker):]
(OUT/'disabled-candidate-test.patch').write_text(''.join(difflib.unified_diff(original.splitlines(True),modified.splitlines(True),fromfile=str(path),tofile=str(path))))
cpus=sorted(set().union(*(core.siblings for core in qemu_pinning.host_cores() if core.node==1)))
command=['taskset','--cpu-list',','.join(map(str,cpus)),'bash','-c',
    '. venuos/env.sh\ncargo xtask ktest qemu -p starry-kernel --arch loongarch64 --config venuos/configs/build-loongarch64-qemu.toml']
try:
    path.write_text(modified)
    with (OUT/'ktest-disabled-candidate.log').open('w') as log:
        result=subprocess.run(command,cwd=ROOT,stdout=log,stderr=subprocess.STDOUT)
finally:
    current=path.read_text()
    if current!=modified:
        raise RuntimeError('test source changed unexpectedly; preserve it for inspection')
    path.write_text(original)
text=(OUT/'ktest-disabled-candidate.log').read_text(errors='replace')
assertion='assert!(aspace.pt.query(start + PAGE_SIZE_4K).is_ok());'
line=modified[:modified.index(assertion,modified.index(name))].count('\n')+1
expected=result.returncode!=0 and f'cow.rs:{line}:' in text and 'assertion failed: aspace.pt.query(start + PAGE_SIZE_4K).is_ok()' in text
(OUT/'disabled-candidate-test.json').write_text(json.dumps(dict(
    expected_failure_observed=expected,exit_code=result.returncode,command=command,host_cpus=cpus,
    source_restored=path.read_text()==original,source_sha256=hashlib.sha256(original.encode()).hexdigest()),indent=2)+'\n')
if not expected:
    raise RuntimeError('disabled-candidate run did not fail at the neighbour mapping assertion')
