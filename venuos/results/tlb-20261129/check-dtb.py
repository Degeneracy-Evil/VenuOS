"""Inspect initialized CPU descriptions; -S prevents any guest execution."""
import json
from pathlib import Path
import struct
import subprocess
HERE=Path(__file__).resolve().parent
qemu=Path.home()/'opt/qemu-10.0.2/bin/qemu-system-riscv64'
rows={}
for feature in ('default','off','on'):
    output=HERE/f'cpu-{feature}.dtb'
    cpu='rv64' if feature=='default' else 'rv64,svvptc='+feature
    command=[str(qemu),'-machine','virt,dumpdtb='+str(output),'-cpu',cpu,'-smp','12','-m','8G','-bios','default','-display','none','-serial','none','-monitor','none','-S']
    run=subprocess.run(command,capture_output=True,text=True,check=True,timeout=10)
    data=output.read_bytes();header=struct.unpack_from('>10I',data)
    assert header[0]==0xd00dfeed
    position=header[2];strings=data[header[3]:header[3]+header[8]]
    path=[];props=[]
    while True:
        tag=struct.unpack_from('>I',data,position)[0];position+=4
        if tag==1:
            end=data.index(0,position);path.append(data[position:end].decode());position=(end+4)&~3
        elif tag==2:path.pop()
        elif tag==3:
            length,nameoff=struct.unpack_from('>II',data,position);position+=8
            value=data[position:position+length];position=(position+length+3)&~3
            name=strings[nameoff:strings.index(0,nameoff)].decode()
            if path and path[-1].startswith('cpu@') and name in ('riscv,isa','riscv,isa-extensions'):
                props.append(dict(path='/'.join(path),name=name,values=value.rstrip(b'\0').decode().split('\0')))
        elif tag==4:pass
        elif tag==9:break
        else:raise ValueError(tag)
    rows[feature]=dict(command=command,properties=props,stderr=run.stderr)
(HERE/'cpu-dtb-audit.json').write_text(json.dumps(rows,indent=2)+'\n')
for key,row in rows.items():
    prop=next(item for item in row['properties'] if item['name']=='riscv,isa')
    print(key,prop['values'])
