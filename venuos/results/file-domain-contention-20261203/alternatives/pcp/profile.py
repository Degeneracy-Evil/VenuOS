import json,re,sys,xml.etree.ElementTree as E
from pathlib import Path
d=Path(__file__).resolve().parent
root=d.parents[3]
ns='{http://github.com/jonhoo/inferno}'
def cover(parts):
 out=[]
 for a,b in sorted(parts):
  if out and a<=out[-1][1]:out[-1]=(out[-1][0],max(b,out[-1][1]))
  else:out.append((a,b))
 return sum(b-a for a,b in out)
def profile(arch):
 p=root/'venuos/results/flame-20261128'/arch
 rows=[]
 for g in E.parse(p/'inline-flamegraph.svg').getroot().iter():
  if not g.tag.endswith('}g'):continue
  t=g.find('{*}title');r=g.find('{*}rect')
  if t is None or r is None:continue
  name=t.text.rsplit(' (',1)[0]
  x=int(r.get(ns+'x'));w=int(r.get(ns+'w'));y=int(r.get('y'))
  rows.append((name,x,x+w,y))
 total=max(b for _,_,b,_ in rows)
 frames=[(s,a,b,h) for s,a,b,h in rows if s in ('starry_kernel::mm::aspace::backend::alloc_frame','starry_kernel::mm::aspace::backend::dealloc_frame')]
 facade=[(s,a,b,h) for s,a,b,h in rows if re.search(r'^<ax_alloc::buddy_slab::GlobalAllocator>::(?:alloc_pages|dealloc_pages)(?:::|$)',s)]
 def analyze(prefix):
  parts=[(a,b) for s,a,b,h in prefix]
  locks={}
  for s,a,b,h in rows:
   if not any(h<parent_h and pa<=a and b<=pb for _,pa,pb,parent_h in prefix):continue
   if any(x in s.lower() for x in ['spin','lock::','lock_raw']):
    locks.setdefault(s,[]).append((a,b))
  zero=[(a,b) for s,a,b,h in rows if 'frame_zero::clear_owned' in s and any(h<hp and l<=a and b<=r for _,l,r,hp in prefix)]
  return {'inclusive':cover(parts),'clear_owned_descendants':cover(zero),'lock_or_spin_named_descendants_overlap':cover([ab for li in locks.values() for ab in li]),'lock_or_spin_names':dict(sorted(((s,cover(ab)) for s,ab in locks.items()),key=lambda kv:-kv[1])[:10])}
 return {'kernel_samples':total,'frame_facade':analyze(frames),'all_page_facade':analyze(facade)}
r={arch:profile(arch) for arch in ['rv64','la64']}
print(json.dumps(r,indent=2))
