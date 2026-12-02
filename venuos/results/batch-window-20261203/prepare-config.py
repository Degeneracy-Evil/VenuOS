"""Generate a candidate or diagnostic config from the pinned contest profile."""
import argparse
from pathlib import Path
import tomllib
parser=argparse.ArgumentParser(description=__doc__)
parser.add_argument('--root',type=Path,required=True)
parser.add_argument('--output',type=Path,required=True)
parser.add_argument('--arch',choices=('riscv64','loongarch64'),required=True)
parser.add_argument('--profile',action='store_true')
args=parser.parse_args()
source=args.root/'venuos/configs'/f'build-{args.arch}-qemu-private-read-around-minshall.toml'
text=source.read_text()
key='features = [\n'
assert text.count(key)==1
items=['starry-kernel/venuos-batch-leaf-lease']
if args.profile: items.insert(1,'starry-kernel/venuos-fault-metrics')
new=text.replace(key,key+''.join(f'  "{i}",\n' for i in items))
assert tomllib.loads(new)['features']==items+tomllib.loads(text)['features']
args.output.write_text(new)
