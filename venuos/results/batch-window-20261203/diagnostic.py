"""Add a same-inode / distinct-inode attribution branch to the existing diagnostic workload."""
import argparse
import hashlib
import pathlib
import subprocess
import tempfile

def call(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)

def edit(text, old, new):
    assert text.count(old)==1, old
    return text.replace(old,new)

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root',type=pathlib.Path,required=True)
    parser.add_argument('--source-disk',type=pathlib.Path,required=True)
    parser.add_argument('--corpus',type=pathlib.Path,required=True)
    parser.add_argument('--out',type=pathlib.Path,required=True)
    parser.add_argument('--cc',required=True)
    args=parser.parse_args()
    d=args.out.resolve(); d.mkdir(parents=True,exist_ok=True)
    text=(args.root/'venuos/experiments/fault-plan/probe.c').read_text()
    text=edit(text,'unsigned char *mapping;', 'unsigned char *mapping[8];')
    text=edit(text,'sum += mapping[i * page];','sum += mapping[j->id][i * page];')
    a=text.index('        for (int off = 0;'); b=text.index('        struct job jobs',a)
    text=text[:a]+'''        int separate = (round==1 && n==8);
        printf("BATCH_SOURCES distinct_files=%d workers=%d\\n",separate?n:1,n);
        int count = separate ? n : 1;
        for (int i=0;i<count;i++) {
            char name[64]; snprintf(name,sizeof(name),"/batchfile%d",i);
            int input = separate ? open(name,O_RDONLY) : fd;
            require(input>=0,"open sample");
            for (int off=0;off<bytes;off+=sizeof(buffer))
                require(pread(input,buffer,sizeof(buffer),off)==sizeof(buffer),"warm");
            mapping[i]=mmap(NULL,bytes,PROT_READ|PROT_WRITE,MAP_PRIVATE,input,0);
            require(mapping[i]!=MAP_FAILED,"map sample");
            if (separate) require(close(input)==0,"close backing");
        }
        for (int i=count;i<n;i++) mapping[i]=mapping[0];
'''+text[b:]
    text=edit(text,'require(munmap((void *)mapping,bytes)==0,"munmap");','for (int i=0;i<count;i++) require(munmap((void *)mapping[i],bytes)==0,"munmap");')
    src=d/'probe.c'; src.write_text(text); binary=d/'fault-plan'
    call(args.cc,'-O2','-pthread','-static','-fno-pie','-no-pie',str(src),'-o',str(binary))
    disk=d/'probe.img';assert not disk.exists()
    call('cp','--reflink=auto','--sparse=always',str(args.source_disk),str(disk))
    def fs(query): return subprocess.check_output(['debugfs','-w','-R',query,str(disk)],stderr=subprocess.STDOUT,text=True)
    for source,name in [(binary,'fault-plan')]+[(args.corpus,f'batchfile{i}') for i in range(8)]:
        assert 'Allocated inode:' in fs(f'write {source} /{name}')
        fs(f'set_inode_field /{name} mode '+('0100755' if name=='fault-plan' else '0100444'))
        with tempfile.TemporaryDirectory(dir=d) as tmp:
            actual=pathlib.Path(tmp)/'actual'
            fs(f'dump /{name} {actual}')
            with source.open('rb') as a,actual.open('rb') as b:
                assert hashlib.file_digest(a,'sha256').digest()==hashlib.file_digest(b,'sha256').digest()
if __name__=='__main__':
    main()
