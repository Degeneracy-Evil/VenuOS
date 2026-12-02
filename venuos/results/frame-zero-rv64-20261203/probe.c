#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <time.h>
#include <unistd.h>
enum { PAGE=4096, ANON=32*1024*1024, FILELEN=16*1024*1024 };
static void require(int ok,const char *m) { if(!ok) {perror(m);exit(1);} }
static uint64_t now(void) {
    struct timespec t;require(clock_gettime(CLOCK_MONOTONIC,&t)==0,"clock");
    return (uint64_t)t.tv_sec*1000000000+t.tv_nsec;
}
void __attribute__((noinline)) frame_begin(void){asm volatile(".word 0x5a100013":::"memory");}
void __attribute__((noinline)) frame_end(void){asm volatile(".word 0x5a200013":::"memory");}
static void anon_trial(int disable,int round) {
    require(prctl(PR_SET_THP_DISABLE,disable,0,0,0)==0,"THP policy");
    frame_begin();
    uint64_t t=now();
    volatile unsigned char *p=mmap(NULL,ANON,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    require(p!=MAP_FAILED,"anonymous mmap");
    for(size_t i=0;i<ANON;i+=PAGE) p[i]=73;
    uint64_t end=now();
    frame_end();
    unsigned long checksum=0;
    for(size_t i=0;i<ANON;i++) {
        unsigned char want=i%PAGE==0 ? 73 : 0;
        require(p[i]==want,"anonymous full-content check");checksum+=p[i];
    }
    require(munmap((void*)p,ANON)==0,"anonymous munmap");
    printf("FRAME_RESULT name=%s round=%d ns=%" PRIu64 " sum=%lu\n",disable?"base":"policy",round,end-t,checksum);
}
static void file_trial(int fd,int round) {
    unsigned char warm[PAGE];
    for(size_t i=0;i<FILELEN;i+=PAGE) require(pread(fd,warm,PAGE,i)==PAGE,"file preheat");
    frame_begin();uint64_t t=now();
    volatile unsigned char *p=mmap(NULL,FILELEN,PROT_READ,MAP_PRIVATE,fd,0);require(p!=MAP_FAILED,"file mmap");
    unsigned long sum=0;for(size_t i=0;i<FILELEN;i+=PAGE)sum+=p[i];
    uint64_t end=now();frame_end();require(sum==509256,"file checksum");
    require(munmap((void*)p,FILELEN)==0,"file munmap");
    printf("FRAME_RESULT name=file round=%d ns=%" PRIu64 " sum=%lu\n",round,end-t,sum);
}
int main(int argc,char **argv){
    if(argc==2&&!strcmp(argv[1],"begin")) {frame_begin();return 0;}
    if(argc==2&&!strcmp(argv[1],"end")) {frame_end();return 0;}
    int fd=open("/fault-data",O_RDONLY);require(fd>=0,"open");
    for(int r=0;r<2;r++) {anon_trial(r==0,r);anon_trial(r!=0,r);file_trial(fd,r);}
    require(close(fd)==0,"close");puts("FRAME_PASS");return 0;
}
