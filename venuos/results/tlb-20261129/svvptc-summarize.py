"""Archive completed on/off controls and independently recheck the treatment."""
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
OUT=ROOT/'venuos/results/tlb-20261129'
spec=importlib.util.spec_from_file_location('util',ROOT/'venuos/scripts/analyze-host-utilization.py')
util=importlib.util.module_from_spec(spec);spec.loader.exec_module(util)
rows={}
for feature in ('off','on'):
    parent=HERE/(feature+'-v2');run=parent/'rv64-linux-1/rv64-1'
    result=json.loads((run/'result.json').read_text());assert result['ok'] and result['script_exit']==0
    audit=json.loads((run.parent/'cpu-feature-audit.json').read_text()) if (run.parent/'cpu-feature-audit.json').exists() else json.loads((parent/'cpu-feature-audit.json').read_text())
    assert len(audit['isa'])==12
    assert all(('svvptc' in isa.split('_'))==(feature=='on') for isa in audit['isa'])
    files={'result.json':run/'result.json','affinity.json':run/'affinity.json','manifest.json':run.parent/'manifest.json','cpu-feature-audit.json':parent/'cpu-feature-audit.json','jit-statistics.json':run/'jit-statistics.json','jit-window-audit.json':run/'jit-window-audit.json'}
    for name,path in files.items():
        if not path.exists():
            candidates=list(parent.rglob(name));assert len(candidates)==1,(name,candidates);path=candidates[0]
        shutil.copy2(path,OUT/f'svvptc-{feature}-{name}')
    stats=json.loads((OUT/f'svvptc-{feature}-jit-window-audit.json').read_text())
    host=util.analyze(run)
    (OUT/f'svvptc-{feature}-host-utilization.json').write_text(json.dumps(host,indent=2)+'\n')
    rows[feature]=dict(elapsed_s=result['elapsed_s'],host=host,isa=audit['isa'],delta=stats['delta'])
assert [x.replace('_svvptc','') for x in rows['on']['isa']]==rows['off']['isa']
a={f:json.loads((OUT/f'svvptc-{f}-affinity.json').read_text()) for f in rows}
keys=json.loads((ROOT/'venuos/logs/linux-comparison-rv12-20261127/plan.json').read_text())['expected_placement']
assert {k:a['on'][k] for k in keys}=={k:a['off'][k] for k in keys}==keys
rows.update(wall_difference_s=round(rows['off']['elapsed_s']-rows['on']['elapsed_s'],2),scope='Single complete-build diagnostic pair, off then on. HMP counters bracket whole script including untimed preparation; no per-instruction performance plugin.',remaining_venuos_vs_off_s=round(710.40-rows['off']['elapsed_s'],2),venuos_vs_on_s=round(710.40-rows['on']['elapsed_s'],2))
(OUT/'svvptc-comparison.json').write_text(json.dumps(rows,indent=2)+'\n')
print(json.dumps({k:v for k,v in rows.items() if k not in ('on','off')}))
