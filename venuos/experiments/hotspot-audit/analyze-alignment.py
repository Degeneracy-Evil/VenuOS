#!/usr/bin/env python3
"""Check the LA64 alignment control using the same per-run coverage audit."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
spec = importlib.util.spec_from_file_location('hotspot_analysis', HERE / 'analyze.py')
analysis = importlib.util.module_from_spec(spec)
spec.loader.exec_module(analysis)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    out = args.output.resolve()
    plan = analysis.read(out / 'alignment-plan.json')
    state = analysis.read(out / 'aligned-runs/matrix.json')
    assert state['state'] == 'complete' and len(state['completed']) == 3
    candidate_path = Path(plan['candidate_config'])
    if not candidate_path.is_absolute():
        candidate_path = ROOT / candidate_path
    assert hashlib.sha256(candidate_path.read_bytes()).hexdigest() == plan['candidate_config_sha256']
    candidate = tomllib.loads(candidate_path.read_text())
    candidate['features'].remove(plan['changed_feature'])
    base_path = Path(plan['base_config'])
    if not base_path.is_absolute():
        base_path = ROOT / base_path
    assert candidate == tomllib.loads(base_path.read_text())
    baseline = analysis.read(out / 'summary.json')
    assert baseline['passed']
    prepared = analysis.read(out / 'aligned-runs/prepared.json')
    parent = analysis.read(out / 'runs/prepared.json')
    assert prepared['images']['la64']['sha256'] == parent['images']['la64']['sha256']
    assert prepared['protect_programs']['la64'] == parent['protect_programs']['la64']
    rows, comparisons = [], []
    for directory in state['completed']:
        row = analysis.audit_run(directory, prepared)
        assert row['arch'] == 'la64'
        case = row['case']
        for name, expected in plan['prediction'][case].items():
            assert row['shape'][name] == expected, (case, name, row['shape'])
        if case != 'protect_64k':
            assert row['inputs'][0]['address_mod_2m'] == 0
        before = next(r for r in baseline['rows'] if r['arch'] == 'la64' and r['case'] == case)
        for field in ['length', 'operations', 'page_size']:
            assert before['inputs'][0][field] == row['inputs'][0][field]
        command = analysis.read(Path(directory) / 'command.json')['command']
        assert command[command.index('--build-config') + 1] == str(candidate_path)
        comparisons.append(dict(case=case, control_shape=before['shape'], aligned_shape=row['shape'],
                                control_address_mod_2m=before['inputs'][0]['address_mod_2m'],
                                aligned_address_mod_2m=row['inputs'][0]['address_mod_2m']))
        rows.append(row)
    result = dict(passed=True, changed_feature=plan['changed_feature'], rows=rows, comparisons=comparisons,
                  scope='Same ISA, exact frozen workload and image, only the existing alignment feature added. Validates leaf geometry and contents, not native speedup, all mmap modes or the full BuildStorm gap.')
    (out / 'alignment-summary.json').write_text(json.dumps(result, indent=2) + '\n')
    for row in comparisons:
        print(row['case'], row['control_shape'], '->', row['aligned_shape'])


if __name__ == '__main__':
    main()
