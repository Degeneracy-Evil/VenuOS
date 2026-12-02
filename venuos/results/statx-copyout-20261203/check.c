#define _GNU_SOURCE
#include <sys/stat.h>
#ifndef STATX_TYPE
#include <linux/stat.h>
#endif
#include <sys/mman.h>
#include <sys/syscall.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <time.h>
#include <unistd.h>

static int read_statx(int fd, void *out) {
    return syscall(SYS_statx, fd, "", AT_EMPTY_PATH, STATX_BASIC_STATS, out);
}

static uint64_t now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) abort();
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static int check(int ok, const char *what) {
    if (!ok) fprintf(stderr, "FAIL: %s (errno=%d)\n", what, errno);
    return ok;
}

int main(void) {
    char name[]="/tmp/statx-copy-XXXXXX";
    int fd=mkstemp(name);
    if (!check(fd>=0 && ftruncate(fd, 8197)==0, "test file")) return 1;
    long page=sysconf(_SC_PAGESIZE);
    if (!check(page > (long)sizeof(struct statx), "page size")) return 1;
    unsigned char *mem=mmap(NULL, 2*page, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    if (!check(mem!=MAP_FAILED, "output pages")) return 1;
    unsigned char *split=mem + page - 31;
    struct statx first, second;
    memset(&first,0xa5,sizeof(first));
    memset(mem,0x5a,2*page);
    if (!check(read_statx(fd,&first)==0 && read_statx(fd,split)==0,"valid split and unaligned destination")) return 1;
    memcpy(&second,split,sizeof(second));
    if (!check((second.stx_mask & (STATX_INO|STATX_MODE|STATX_SIZE))==(STATX_INO|STATX_MODE|STATX_SIZE) &&
               second.stx_ino && second.stx_size==8197 && S_ISREG(second.stx_mode),"file metadata")) return 1;
    if (!check(!memcmp(&first,&second,sizeof(first)) && split[-1]==0x5a && split[sizeof(second)]==0x5a,
               "all returned bytes initialized and guard bytes preserved")) return 1;
    if (!check(mprotect(mem+page,page,PROT_NONE)==0,"page protection")) return 1;
    errno=0;
    if (!check(read_statx(fd,split)==-1 && errno==EFAULT,"partially inaccessible output")) return 1;
    errno=0;
    if (!check(syscall(SYS_statx,AT_FDCWD,name,0,0x80000000u,mem+page)==-1 && errno==EINVAL,"reserved mask before output")) return 1;
    errno=0;
    if (!check(syscall(SYS_statx,AT_FDCWD,"/statx-copy-missing-file",0,STATX_BASIC_STATS,mem+page)==-1 && errno==ENOENT,"lookup error before output")) return 1;
    if (!check(unlink(name)==0,"remove test file")) return 1;
    for (unsigned round=0;round<5;round++) {
        const unsigned repeats=4096;
        uint64_t sum=0;
        uint64_t before=now();
        for (unsigned i=0;i<repeats;i++) {
            if (read_statx(fd,&first)) return 1;
            sum+=first.stx_size;
        }
        uint64_t after=now();
        if (!check(sum==(uint64_t)8197*repeats && after>before,"measured result")) return 1;
        printf("STATX_ROUND %u %" PRIu64 "\n", round,after-before);
    }
    if (!check(munmap(mem,2*page)==0 && close(fd)==0,"cleanup")) return 1;
    puts("STATX_COPY_OK");
    return 0;
}
