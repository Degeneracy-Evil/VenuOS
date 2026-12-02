#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { FILES=256, MAXWORK=8, OPS=2048 };
static void check(int ok, const char *what) {
    if (!ok) { perror(what); exit(2); }
}
static uint64_t clock_ns(void) {
    struct timespec ts;
    check(clock_gettime(CLOCK_MONOTONIC,&ts)==0,"monotonic clock");
    return (uint64_t)ts.tv_sec*1000000000+ts.tv_nsec;
}
static void barrier(int fd, int writing) {
    char b=1;
    ssize_t n;
    do n=writing ? write(fd,&b,1) : read(fd,&b,1); while (n<0 && errno==EINTR);
    check(n==1,"barrier");
}
static unsigned char *map_one(int fd) {
    unsigned char *p=mmap(NULL,4096,PROT_READ,MAP_SHARED,fd,0);
    check(p!=MAP_FAILED,"mmap");
    return p;
}
static void paired(int fds[FILES],int n,int round) {
    int ready[2],go[2],done[2];
    check(pipe(ready)==0 && pipe(go)==0 && pipe(done)==0,"pipes");
    pid_t kids[MAXWORK];
    for (int i=0;i<n;i++) {
        kids[i]=fork();
        check(kids[i]>=0,"fork");
        if (!kids[i]) {
            cpu_set_t set;
            CPU_ZERO(&set); CPU_SET(i,&set);
            check(sched_setaffinity(0,sizeof(set),&set)==0,"affinity");
            barrier(ready[1],1);
            barrier(go[0],0);
            unsigned checksum=0,expected=0;
            for (int j=0;j<OPS/n;j++) {
                int idx=(37*j+31*i+round)%FILES;
                unsigned char *p=map_one(fds[idx]);
                if ((j%64)==0) { checksum+=*p; expected+=idx; }
                check(munmap(p,4096)==0,"unmap transient");
            }
            check(checksum==expected,"inode bytes");
            barrier(done[1],1); _exit(0);
        }
    }
    for (int i=0;i<n;i++) barrier(ready[0],0);
    unsigned char *hold[FILES];
    for (int i=0;i<FILES;i++) {
        hold[i]=map_one(fds[i]);
        check(*hold[i]==i,"held inode");
    }
    uint64_t start=clock_ns();
    for (int i=0;i<n;i++) barrier(go[1],1);
    for (int i=0;i<n;i++) barrier(done[0],0);
    uint64_t dt=clock_ns()-start;
    for (int i=0;i<n;i++) {
        int status;
        check(waitpid(kids[i],&status,0)==kids[i] && WIFEXITED(status) && WEXITSTATUS(status)==0,"child status");
    }
    for (int i=0;i<FILES;i++) check(munmap(hold[i],4096)==0,"unmap held");
    for (int i=0;i<2;i++) { close(ready[i]); close(go[i]); close(done[i]); }
    printf("DOMAIN %d %d %llu\n",n,round,(unsigned long long)dt); fflush(stdout);
}
int main(void) {
    int fds[FILES], widths[]={1,4,8};
    check(mkdir("/domain-pool",0700)==0 && chdir("/domain-pool")==0,"directory");
    for (int i=0;i<FILES;i++) {
        char name[32]; unsigned char byte=i;
        snprintf(name,sizeof(name),"d-%03d",i);
        fds[i]=open(name,O_CREAT|O_EXCL|O_RDWR,0600);
        check(fds[i]>=0 && ftruncate(fds[i],4096)==0 && write(fds[i],&byte,1)==1,"create fixture");
    }
    for (int r=0;r<3;r++) for (int k=0;k<3;k++) paired(fds,widths[(r+k)%3],r);
    for (int i=0;i<FILES;i++) close(fds[i]);
    puts("DOMAIN_OK");
    return 0;
}
