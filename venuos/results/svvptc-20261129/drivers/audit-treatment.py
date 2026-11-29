"""Audit the seven native attempts without modifying their records."""
from pathlib import Path
import copy, hashlib, json, shlex
HERE = Path(__file__).resolve().parent
read = lambda p: json.loads(p.read_text())
sha = lambda p: hashlib.sha256(p.read_bytes()).hexdigest()
rows = read(HERE / 'timing-continuation/completed.json')
failures = read(HERE / 'timing-continuation/failed-attempts.json')
reference_command = reference_manifest = None
records = []
for row in rows + failures:
    directory = Path(row['directory'])
    command_path = directory / 'rv64-1/cmd.txt'
    manifest_path = directory / 'manifest.json'
    command = shlex.split(command_path.read_text())
    assert '-plugin' not in command and '-gdb' not in command
    cpu = command.index('-cpu') + 1
    assert command[cpu] == 'rv64,svvptc=' + row['mode']
    command[cpu] = 'rv64,svvptc=<treatment>'
    command = [part.replace(str(directory), '<run>') for part in command]
    manifest = read(manifest_path)
    normalized = copy.deepcopy(manifest)
    normalized['assets']['rv64']['image'] = '<private-copy>'
    normalized['svvptc'] = '<treatment>'
    assert manifest['instrumented'] is False
    if reference_command is None:
        reference_command, reference_manifest = command, normalized
    assert command == reference_command
    assert normalized == reference_manifest
    console_path = directory / 'rv64-1/console.log'
    console = console_path.read_text(errors='replace').replace('\r', '')
    selection = 'enabled' if row['mode'] == 'on' else 'disabled'
    assert console.count('RISC-V Svvptc new-PTE visibility: ' + selection + '\n') == 1
    assert row['placement'] == rows[0]['placement'] if 'placement' in row else True
    records.append(dict(directory=str(directory), mode=row['mode'], ok=row['result']['ok'],
                        command_sha256=sha(command_path), manifest_sha256=sha(manifest_path),
                        console_sha256=sha(console_path)))
output = dict(passed=True, attempts=len(records), successful=sum(r['ok'] for r in records),
              records=records, normalized_command=reference_command,
              normalized_manifest=reference_manifest,
              normalizations=['per-attempt report/disk directory', 'svvptc treatment'],
              scope='All native attempts, including the failed OFF trial; no binary or disk hashes are recomputed while another native VM is measured.')
(HERE / 'treatment-audit.json').write_text(json.dumps(output, indent=2) + '\n')
print('SVVPTC_TREATMENT_AUDIT_PASS', len(records))
