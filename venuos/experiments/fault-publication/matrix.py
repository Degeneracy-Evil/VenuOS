#!/usr/bin/env python3
"""Run one prepared campaign serially and stop on the first failure."""
import argparse
import datetime
import hashlib
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--include-linux', action='store_true')
    args = parser.parse_args()
    out = args.output.resolve()
    status = out / 'matrix.json'
    assert not status.exists(), status
    patch = subprocess.check_output(['git', 'diff', 'HEAD', '--', '*.rs'], cwd=ROOT)
    (out / 'native-source.patch').write_bytes(patch)
    state = dict(state='running', completed=[], source_patch_sha256=hashlib.sha256(patch).hexdigest(),
                 started=datetime.datetime.now().astimezone().isoformat())

    def save():
        status.write_text(json.dumps(state, indent=2) + '\n')

    save()
    try:
        for sample in range(1, 4):
            for arch in ['rv64', 'la64']:
                systems = (['linux', 'venuos'] if sample % 2 else ['venuos', 'linux']) if args.include_linux else ['venuos']
                for system in systems:
                    assert subprocess.check_output(['git', 'diff', 'HEAD', '--', '*.rs'], cwd=ROOT) == patch
                    command = [sys.executable, str(HERE / 'run.py'), '--output', str(out), 'run',
                               '--arch', arch, '--system', system, '--sample', str(sample)]
                    state['current'] = dict(arch=arch, system=system, sample=sample, command=command)
                    save()
                    subprocess.run(command, cwd=ROOT, check=True)
                    state['completed'].append(dict(arch=arch, system=system, sample=sample,
                                                   directory=f'{arch}-{system}-{sample}'))
                    save()
        state.update(state='complete', finished=datetime.datetime.now().astimezone().isoformat())
        save()
    except BaseException as error:
        state.update(state='failed', error=repr(error))
        save()
        raise


if __name__ == '__main__':
    main()
