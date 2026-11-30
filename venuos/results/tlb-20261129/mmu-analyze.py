"""Attribute bounded translation-instruction counts to same-ELF physical functions."""
from bisect import bisect_right
from collections import Counter
import hashlib
import json
from pathlib import Path
ROOT=Path('/home/wzy/Venuos');HERE=Path(__file__).resolve().parent
maps={'venuos':ROOT/'venuos/logs/flame-20261128/entries/rv64/functions.json','linux':ROOT/'venuos/logs/linux-irq-read-20261128/symbols-linux/functions.json'}
sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
traces={}
trace=None
for line in (HERE/'sites/addr2line-binutils246.txt').read_text().splitlines():
    if line.startswith('0x') and all(c in '0123456789abcdef' for c in line[2:]):
        trace=line;traces[trace]=[]
    elif trace is not None:traces[trace].append(line)
result={}
for system,path in maps.items():
    rows=sorted(json.loads(path.read_text()),key=lambda r:r['address']);starts=[r['address'] for r in rows]
    def lookup(pc):
        i=bisect_right(starts,pc)-1
        if i>=0 and rows[i]['address']<=pc<rows[i]['address']+rows[i]['size']:
            return rows[i]['name']
        return 'unmapped:'+hex(pc)
    source=HERE/f'full-{system}/mmu-counts.json'
    data=json.loads(source.read_text());assert data['started'] and data['stopped']
    summary=json.loads((source.parent/'summary.json').read_text());assert summary['result']['ok']
    totals=Counter();owners=Counter();edges=Counter();enriched=[]
    for site in data['sites']:
        assert sum(site['cpus'])==site['count']==sum(c['count'] for c in site['callers'])
        for cpu,n in enumerate(site['cpus']):assert n==sum(c['count'] for c in site['callers'] if c['cpu']==cpu)
        owner=lookup(int(site['pc'],16));kind=site['kind'];totals[kind]+=site['count'];owners[kind,owner]+=site['count']
        callers=Counter()
        for call in site['callers']:
            ra=int(call['ra'],16)
            caller=lookup(ra-1) if ra else 'zero-ra'
            callers[caller]+=call['count'];edges[kind,owner,caller]+=call['count']
        enriched.append(dict(**site,physical_function=owner,inline_trace=traces.get(site['pc'],[]) if system=='venuos' else [],return_address_functions=[dict(function=f,count=n) for f,n in callers.most_common()]))
    assert dict(totals)=={k:v for k,v in summary['totals'].items() if v}
    result[system]=dict(totals=totals,sites=sorted(enriched,key=lambda s:s['count'],reverse=True),owners=[dict(kind=k,physical_function=f,count=n) for (k,f),n in owners.most_common()],edges=[dict(kind=k,physical_function=f,return_address_function=c,count=n) for (k,f,c),n in edges.most_common()],counts_sha256=sha(source),function_index_sha256=sha(path),scope=summary['scope'])
    print(system,dict(totals))
    for row in result[system]['owners'][:12]:print(row)
result['limits']=['RA identifies a machine return continuation, not a complete Rust call chain; tail calls and inlining can skip logical callers.','Instruction counts are from independently instrumented executions, not native timing samples.','satp_write_instruction includes all write-form encodings and does not establish that the root value changed.','Counts exclude firmware below the kernel PC threshold; classifications distinguish encoded operands, not runtime ASID/address values.']
(HERE/'analysis.json').write_text(json.dumps(result,indent=2)+'\n')
