from pathlib import Path
import subprocess, sys
out=Path(sys.argv[1])
for stage, script in [('preparation','/tmp/venuos-profile-preparation.py'),('series','/tmp/venuos-profile-series.py')]:
    with (out/f'{stage}.log').open('w') as log:
        result=subprocess.run(['python3',script,str(out)],stdout=log,stderr=subprocess.STDOUT)
    if result.returncode: sys.exit(result.returncode)
