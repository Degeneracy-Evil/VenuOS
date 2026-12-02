#define _GNU_SOURCE
#include <errno.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

struct shared { _Atomic int turn; unsigned long waits[2],wakes[2],hits[2],rechecks[2]; };
static void check(int yes,const char *why){if(!yes){perror(why);_exit(1);}}
static uint64_t now(void){struct timespec t;check(clock_gettime(CLOCK_MONOTONIC,&t)==0,"time");return (uint64_t)t.tv_sec*1000000000+t.tv_nsec;}
static void pin(unsigned cpu){cpu_set_t m;CPU_ZERO(&m);CPU_SET(cpu,&m);check(syscall(SYS_sched_setaffinity,0,sizeof m,&m)==0,"affinity");}
static void turn(struct shared *s,int index,int expected)
{
    for(;;) {
        int old=atomic_load_explicit(&s->turn,memory_order_acquire);
        if(old==expected)break;
        check(old==expected-1,"sequence");
        s->waits[index]++;
        if(syscall(SYS_futex,&s->turn,0,old,NULL,NULL,0)<0){
            check(errno==EAGAIN||errno==EINTR,"wait");s->rechecks[index]++;
        }
    }
    atomic_store_explicit(&s->turn,expected+1,memory_order_release);
    long res=syscall(SYS_futex,&s->turn,1,1,NULL,NULL,0);
    check(res==0||res==1,"wake");
    s->wakes[index]++;s->hits[index]+=res;
}
int main(void)
{
    enum { TRIPS=1500 };
    pin(0);
    for(int rep=0;rep<5;rep++) for(int pos=0;pos<2;pos++) {
        int remote=(rep+pos)&1;
        struct shared *s=mmap(NULL,4096,PROT_READ|PROT_WRITE,MAP_SHARED|MAP_ANONYMOUS,-1,0);
        check(s!=MAP_FAILED,"mmap");
        atomic_init(&s->turn,0);
        pid_t child=fork();check(child>=0,"fork");
        if(child==0){pin(remote);for(int i=0;i<TRIPS;i++)turn(s,1,i*2+1);_exit(0);}
        uint64_t start=now();
        for(int i=0;i<TRIPS;i++)turn(s,0,i*2);
        int status;
        check(waitpid(child,&status,0)==child && WIFEXITED(status)&&WEXITSTATUS(status)==0,"child");
        uint64_t elapsed=now()-start;
        check(s->turn==TRIPS*2&&s->wakes[0]==TRIPS&&s->wakes[1]==TRIPS&&s->hits[0]+s->hits[1]>0,"completion");
        printf("FUTEX_ROUND %d %d %llu %lu %lu %lu %lu\n",remote,rep,(unsigned long long)elapsed,s->waits[0]+s->waits[1],s->wakes[0]+s->wakes[1],s->hits[0]+s->hits[1],s->rechecks[0]+s->rechecks[1]);
        check(munmap(s,4096)==0,"unmap");
    }
    puts("FUTEX_OK");
}
