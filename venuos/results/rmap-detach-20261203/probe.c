#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { page=4096, pages=2048, children=3 };
const size_t bytes=(size_t)pages*page;
struct sample { uint64_t cpu, wall; };
static void require(int yes, const char *op) {
    if (!yes) { perror(op); _Exit(2); }
}
static uint64_t now(clockid_t clock) {
    struct timespec ts;
    require(clock_gettime(clock,&ts)==0,"clock_gettime");
    return (uint64_t)ts.tv_sec*1000000000 + ts.tv_nsec;
}
static unsigned char val(size_t i) { return 1 + i%251; }
static void check(const unsigned char *p) {
    for (size_t i=0; i<pages; i++) require(p[page*i+39]==val(i),"shared private data");
}
static unsigned char *mapping(void) {
    unsigned char *p=mmap(NULL,bytes,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    require(p!=MAP_FAILED,"mmap");
    require(madvise(p,bytes,MADV_NOHUGEPAGE)==0,"MADV_NOHUGEPAGE");
    require(madvise(p,bytes,MADV_DONTNEED)==0,"MADV_DONTNEED");
    for (size_t i=0;i<pages;i++) p[page*i+39]=val(i);
    return p;
}
static struct sample detach(unsigned char *p) {
    uint64_t start=now(CLOCK_PROCESS_CPUTIME_ID), wall=now(CLOCK_MONOTONIC);
    require(munmap(p,bytes)==0,"munmap");
    struct sample s={.wall=now(CLOCK_MONOTONIC)-wall,.cpu=now(CLOCK_PROCESS_CPUTIME_ID)-start};
    unsigned char slot;
    errno=0;
    require(mincore(p,page,&slot)==-1 && errno==ENOMEM,"unmapped first page");
    require(mincore(p+bytes-page,page,&slot)==-1 && errno==ENOMEM,"unmapped last page");
    return s;
}
static struct sample aliased(void) {
    unsigned char *p=mapping();
    pid_t ids[children];
    int wake[children][2], results[children][2],ready[2];
    require(pipe(ready)==0,"ready pipe");
    for(int i=0;i<children;i++) {
        require(pipe(wake[i])==0 && pipe(results[i])==0,"alias pipes");
        ids[i]=fork();
        require(ids[i]>=0,"fork");
        if(ids[i]==0) {
            char cmd;
            require(write(ready[1],"r",1)==1 && read(wake[i][0],&cmd,1)==1 && cmd=='x',"alias barrier");
            check(p);
            p[39]=(unsigned char)(200+i);
            require(p[39]==200+i,"child private write");
            struct sample s=detach(p);
            require(write(results[i][1],&s,sizeof(s))==(ssize_t)sizeof(s),"alias result");
            _Exit(0);
        }
    }
    for(int i=0;i<children;i++) {
        char ack;
        require(read(ready[0],&ack,1)==1 && ack=='r',"wait for alias");
    }
    struct sample sum={0};
    for(int i=children-1;i>=0;i--) {
        struct sample s;
        require(write(wake[i][1],"x",1)==1 && read(results[i][0],&s,sizeof(s))==(ssize_t)sizeof(s),"record alias");
        int status;
        require(waitpid(ids[i],&status,0)==ids[i] && WIFEXITED(status) && WEXITSTATUS(status)==0,"alias child");
        sum.cpu+=s.cpu; sum.wall+=s.wall;
        close(wake[i][0]); close(wake[i][1]); close(results[i][0]); close(results[i][1]);
    }
    close(ready[0]); close(ready[1]);
    check(p);
    detach(p);
    return sum;
}
int main(void) {
    setvbuf(stdout,NULL,_IOLBF,0);
    for(int i=0;i<5;i++) {
        unsigned char *p=mapping(); check(p);
        struct sample a=detach(p), b=aliased();
        printf("PRIVATE_ROUND %d %" PRIu64 "\nPRIVATE_WALL %d %" PRIu64 "\n",i,a.cpu,i,a.wall);
        printf("ALIAS_ROUND %d %" PRIu64 "\nALIAS_WALL %d %" PRIu64 "\n",i,b.cpu,i,b.wall);
    }
    puts("RMAP_DETACH_OK");
    return 0;
}
