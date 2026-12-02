#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

static void check(int ok, const char *name)
{
    if (!ok) { perror(name); exit(1); }
}
static uint64_t now_ns(void)
{
    struct timespec t;
    check(clock_gettime(CLOCK_MONOTONIC, &t) == 0, "clock");
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}
int main(void)
{
    const char *path="/work/tgoskits/.reference-inode-record";
    const char content[]="ext4 inode data";
    struct timespec fixed[2]={{1100000000,0},{1100000001,0}};
    struct stat st;
    int keep=open(path,O_CREAT|O_EXCL|O_RDWR,0640);
    check(keep>=0 && write(keep,content,sizeof content)==sizeof content,"create");
    check(futimens(keep,fixed)==0 && fstat(keep,&st)==0 && st.st_atim.tv_sec==fixed[0].tv_sec,"utime readback");
    for(int round=0; round<5; round++) {
        for(int kind=0; kind<3; kind++) {
            uint64_t start=now_ns();
            for(int op=0; op<512; op++) {
                char data[sizeof content];
                if(kind==0) {
                    int fd=open(path,O_RDONLY);
                    check(fd>=0 && read(fd,data,sizeof data)==sizeof data && !memcmp(data,content,sizeof data) && close(fd)==0,"read-close");
                } else if(kind==1) {
                    fixed[0].tv_sec=1100000000+(op&1);
                    check(futimens(keep,fixed)==0 && fstat(keep,&st)==0 && st.st_atim.tv_sec==fixed[0].tv_sec && st.st_mtim.tv_sec==fixed[1].tv_sec,"set-stat");
                } else {
                    check(fstat(keep,&st)==0 && st.st_size==(off_t)sizeof content && (st.st_mode&0777)==0640,"stat");
                }
            }
            printf("METADATA_ROUND %d %d %llu\n",kind,round,(unsigned long long)(now_ns()-start));
        }
    }
    check(fsync(keep)==0 && unlink(path)==0 && fstat(keep,&st)==0 && st.st_nlink==0 && close(keep)==0,"sync unlink");
    check(stat(path,&st)<0 && errno==ENOENT,"gone");
    puts("METADATA_OK");
}
