#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

enum { FILES = 256, PAGE = 4096 };
static int fds[FILES];
static volatile unsigned char *maps[FILES];
static unsigned char contents[PAGE];

static void check(int ok,const char *what){
    if(!ok){fprintf(stderr,"MEMORY_FAIL %s errno=%d\n",what,errno);_Exit(2);}
}
static void snapshot(const char *stage){
    char raw[1024],line[200];int fd=open("/proc/meminfo2",O_RDONLY);
    check(fd>=0,"usage open");ssize_t n=read(fd,raw,sizeof(raw)-1);
    check(n>0 && n<(ssize_t)sizeof(raw) && close(fd)==0,"usage read");
    raw[n]=0;raw[strcspn(raw,"\r\n")]=0;
    FILE *f=fopen("/proc/meminfo","r");check(f!=NULL,"meminfo open");
    long free_kb=-1;
    while(fgets(line,sizeof(line),f)) if(sscanf(line,"MemFree: %ld kB",&free_kb)==1)break;
    check(fclose(f)==0 && free_kb>=0,"memory accounting");
    printf("FILE_DOMAIN_USAGE stage=%s free_kb=%ld %s\n",stage,free_kb,raw);
}
static unsigned value(int id){return 1u+(unsigned)id%251u;}
int main(int argc,char **argv){
    check(argc==2 && (!strcmp(argv[1],"one")||!strcmp(argv[1],"many")),"mode");
    int many=!strcmp(argv[1],"many");
    setvbuf(stdout,NULL,_IOLBF,0);
    char directory[64],name[100];snprintf(directory,sizeof(directory),"/.file-domain-%ld",(long)getpid());
    check(!mkdir(directory,0700),"private directory");
    snapshot("initial");
    for(int i=0;i<FILES;i++){
        snprintf(name,sizeof(name),"%s/%03d",directory,i);
        fds[i]=open(name,O_CREAT|O_EXCL|O_RDWR,0600);check(fds[i]>=0,"create");
        memset(contents,(int)value(i),sizeof(contents));
        check(pwrite(fds[i],contents,sizeof(contents),0)==sizeof(contents),"seed file");
        check(pread(fds[i],contents,sizeof(contents),0)==sizeof(contents) && contents[0]==value(i),"prewarm");
    }
    snapshot("warm");
    for(int i=0;i<FILES;i++){
        maps[i]=mmap(NULL,PAGE,PROT_READ|PROT_WRITE,MAP_PRIVATE,fds[many?i:0],0);
        check(maps[i]!=MAP_FAILED,"map");
    }
    snapshot("mapped");
    unsigned long sum=0;
    for(int i=0;i<FILES;i++){unsigned v=maps[i][0];check(v==value(many?i:0),"page data");sum+=v;}
    snapshot("resident");
    for(int i=0;i<FILES;i++)check(!munmap((void*)maps[i],PAGE),"unmap");
    snapshot("unmapped");
    for(int i=0;i<FILES;i++){
        check(!close(fds[i]),"close");snprintf(name,sizeof(name),"%s/%03d",directory,i);check(!unlink(name),"unlink");
    }
    check(!rmdir(directory),"rmdir");
    snapshot("released");
    printf("FILE_DOMAIN_MEMORY_PASS mode=%s files=%d checksum=%lu\n",argv[1],FILES,sum);
    return 0;
}
