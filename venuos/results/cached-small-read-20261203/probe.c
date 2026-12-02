#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { PREFIX = 8192, REPEATS = 7, READS = 4096, OPENS = 1024 };
static const char *paths[] = {"/work/tgoskits/Cargo.lock", "/usr/bin/ld",
    "/root/.rustup/toolchains/nightly-2026-05-28-riscv64gc-unknown-linux-gnu/bin/rustc"};
static unsigned char reference[3][PREFIX];
static int files[3];
static uint64_t now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts)) { perror("clock_gettime"); exit(1); }
    return (uint64_t)ts.tv_sec * UINT64_C(1000000000) + (uint64_t)ts.tv_nsec;
}
static void require(int good, const char *what) {
    if (!good) { fprintf(stderr, "SHORT_READ_FAILED %s errno=%d\n", what, errno); exit(1); }
}
static void validate_namespace(void) {
    const char *old = "/tmp/short-read-old", *new = "/tmp/short-read-new";
    int fd = open(old, O_CREAT | O_EXCL | O_RDWR, 0600);
    require(fd >= 0, "create");
    unsigned char data[PREFIX], out[256];
    for (size_t i=0; i<sizeof data; i++) data[i]=(i * 17u + 3u) & 255u;
    require(write(fd, data, sizeof data) == sizeof data, "write");
    require(rename(old, new) == 0 && access(old,F_OK)<0 && errno==ENOENT, "rename");
    int alias = open(new, O_RDONLY);
    require(alias >= 0 && unlink(new) == 0 && access(new,F_OK)<0 && errno==ENOENT, "unlink");
    require(pread(alias,out,sizeof out,4092)==sizeof out && memcmp(out,data+4092,sizeof out)==0,"cross-page");
    require(ftruncate(fd,4100)==0, "truncate");
    require(pread(alias,out,sizeof out,4092)==8 && memcmp(out,data+4092,8)==0,"short EOF");
    require(pread(alias,out,sizeof out,4100)==0 && close(alias)==0 && close(fd)==0,"EOF");
    puts("SHORT_READ_NAMESPACE_OK");
}
static void timed_read(const char *name, size_t size, int open_each, int round) {
    unsigned char buf[4096]; uint64_t digest=0;
    int count=open_each ? OPENS : READS;
    uint64_t start=now_ns();
    for (int op=0;op<count;op++) {
        int which=(op + round)%3;
        size_t off=open_each ? 0 : (size_t)(((unsigned)op * 97u + 4051u) % (PREFIX - size + 1));
        int fd=files[which];
        if (open_each) {
            struct stat st;
            fd=open(paths[which], O_RDONLY);
            require(fd>=0 && fstat(fd,&st)==0 && S_ISREG(st.st_mode), "open/fstat");
        }
        ssize_t got=open_each ? read(fd,buf,size) : pread(fd,buf,size,(off_t)off);
        require(got==(ssize_t)size && memcmp(buf,reference[which]+off,size)==0,name);
        digest+=buf[op%size];
        if (open_each) require(close(fd)==0,"close");
    }
    uint64_t elapsed=now_ns()-start;
    printf("SHORT_READ %s %d %" PRIu64 " %d %" PRIu64 "\n",name,round,elapsed,count,digest);
}
int main(void) {
    validate_namespace();
    for (int i=0;i<3;i++) {
        files[i]=open(paths[i],O_RDONLY);
        require(files[i]>=0 && pread(files[i],reference[i],PREFIX,0)==PREFIX,paths[i]);
    }
    for (int i=0;i<REPEATS;i++) {
        if (i%2==0) {
            timed_read("64",64,0,i); timed_read("256",256,0,i);
            timed_read("4096",4096,0,i); timed_read("open",64,1,i);
        } else {
            timed_read("open",64,1,i); timed_read("4096",4096,0,i);
            timed_read("256",256,0,i); timed_read("64",64,0,i);
        }
    }
    uint64_t start=now_ns();
    int rc=system("export PATH=/root/.cargo/bin:/usr/local/bin:/usr/bin:/bin:/sbin:/usr/sbin HOME=/root RUSTUP_HOME=/root/.rustup CARGO_HOME=/root/.cargo RUSTUP_TOOLCHAIN=nightly-2026-05-28 CARGO_NET_OFFLINE=true; cargo new --vcs none /tmp/short-read-minibuild && cd /tmp/short-read-minibuild && cargo build && test \"$(./target/debug/short-read-minibuild)\" = 'Hello, world!'");
    require(WIFEXITED(rc) && !WEXITSTATUS(rc),"Cargo new/build/execute");
    printf("SHORT_READ_COMPILE %" PRIu64 "\n",now_ns()-start);
    puts("SHORT_READ_OK");
    return 0;
}
