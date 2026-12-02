"""Index collisions for simultaneous logical pages; excludes guest timing and scheduling."""
import json
from collections import Counter
from pathlib import Path
def old(page):return page&15
def high(page):return ((page*0x9e3779b9)&0xffffffff)>>28
def grouped(page):return (page&15)^high(page>>4)
def collisions(ids):return sum(n*(n-1)//2 for n in Counter(ids).values())
strides=[1,2,4,8,16,32,37,64,127,128,256,512,1024,4096]
out={}
for label,h in [('modulo',old),('multiply_high',high),('grouped_xor',grouped)]:
 out[label]={'simultaneous_8_mean_pair_collisions_across_4096_base_pages':{stride:sum(collisions([h(base+i*stride) for i in range(8)]) for base in range(4096))/4096 for stride in strides},'distinct_shards_over_each_aligned_16_pages_across_65536_keys':dict(sorted(Counter(len({h(b+i) for i in range(16)}) for b in range(0,65536,16)).items()))}
Path(__file__).with_suffix('.json').write_text(json.dumps(out,indent=2)+'\n')
