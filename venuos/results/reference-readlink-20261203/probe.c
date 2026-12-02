#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static void require(int ok, const char *s) {
    if (!ok) { perror(s); exit(2); }
}
static uint64_t now(void) {
    struct timespec ts;
    require(clock_gettime(CLOCK_MONOTONIC, &ts)==0, "clock");
    return (uint64_t)ts.tv_sec*1000000000+ts.tv_nsec;
}
static void verify_target(const char *path,const char *expected,size_t cap) {
    char buf[256]; memset(buf,0x5a,sizeof(buf));
    size_t n=strlen(expected);
    if (n>cap) n=cap;
    require(syscall(SYS_readlinkat,AT_FDCWD,path,buf,cap)==(ssize_t)n,"readlinkat length");
    require(memcmp(buf,expected,n)==0 && (unsigned char)buf[n]==0x5a,"target bytes/terminator");
}
int main(void) {
    const size_t sizes[]={6,59,60,130};
    const char *names[]={"short","near","edge","block"};
    char targets[4][160];
    require(mkdir("/link-bench",0755)==0 && chdir("/link-bench")==0,"ext4 directory");
    for (int i=0;i<4;i++) {
        memset(targets[i],'a'+i,sizes[i]); targets[i][sizes[i]]=0;
        require(symlink(targets[i],names[i])==0,"symlink");
        verify_target(names[i],targets[i],12);
        verify_target(names[i],targets[i],180);
    }
    struct timespec old[2]={{86400,0},{86400,0}};
    require(utimensat(AT_FDCWD,names[0],old,AT_SYMLINK_NOFOLLOW)==0,"set link atime");
    struct stat before,after;
    require(lstat(names[0],&before)==0 && before.st_atime==86400,"before atime");
    verify_target(names[0],targets[0],180);
    require(lstat(names[0],&after)==0 && after.st_atime>before.st_atime,"after atime");
    require(symlink("old-name","swap")==0 && symlink("new-name","replacement")==0,"replacement");
    verify_target("swap","old-name",100);
    require(rename("replacement","swap")==0,"rename");
    verify_target("swap","new-name",100);
    require(unlink("swap")==0,"unlink");
    char tmp[128];
    errno=0; require(readlink("swap",tmp,sizeof(tmp))==-1 && errno==ENOENT,"unlink visibility");
    require(readlink("/proc/self/exe",tmp,sizeof(tmp))>0,"procfs");
    for (int r=0;r<5;r++) {
      for(int j=0;j<4;j++) {
        int i=(j+r)%4;
        uint64_t begin=now();
        for(int k=0;k<4096;k++) verify_target(names[i],targets[i],180);
        printf("LINK %zu %d %llu\n",sizes[i],r,(unsigned long long)(now()-begin));
      }
    }
    puts("LINK_OK");
    return 0;
}
