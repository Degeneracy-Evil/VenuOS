/* Warm user loads crossed with syscalls, PTE changes and MM switches. */
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <pthread.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

struct peer { int command[2], reply[2]; pid_t pid; pthread_t thread; };
static struct peer process_peer, thread_peer;
static void *protected_page;
static volatile uint64_t sink;
static unsigned sample, rounds;
static const char *names[] = {"none","getpid","protect","noop","mapnone","thread","process"};

static void require(int ok, const char *message) {
    if (!ok) { fprintf(stderr,"MICRO_FAIL %s: %s\n",message,strerror(errno)); exit(1); }
}
static unsigned number(const char *value) {
    char *end; unsigned long n = strtoul(value,&end,10);
    require(*value && !*end && n > 0 && n <= 100000,"positive argument <= 100000");
    return (unsigned)n;
}
static uint64_t now(void) {
    struct timespec t; require(clock_gettime(CLOCK_MONOTONIC,&t) == 0,"clock");
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + (uint64_t)t.tv_nsec;
}
static void byte_write(int fd, unsigned char value) {
    ssize_t n;
    do { n = write(fd,&value,1); } while (n < 0 && errno == EINTR);
    require(n == 1,"pipe write");
}
static unsigned char byte_read(int fd) {
    unsigned char value; ssize_t n;
    do { n = read(fd,&value,1); } while (n < 0 && errno == EINTR);
    require(n == 1,"pipe read"); return value;
}
static void serve(struct peer *p) {
    require(sched_getcpu() == 0,"peer CPU"); byte_write(p->reply[1],0x7a);
    for (;;) {
        unsigned char value = byte_read(p->command[0]);
        if (value == 0) return;
        require(value == 1,"peer request"); byte_write(p->reply[1],value);
    }
}
static void *thread_main(void *p) { serve(p); return NULL; }
static void peers_start(void) {
    require(pipe(process_peer.command) == 0 && pipe(process_peer.reply) == 0,"process pipes");
    process_peer.pid = fork(); require(process_peer.pid >= 0,"fork peer");
    if (process_peer.pid == 0) {
        close(process_peer.command[1]); close(process_peer.reply[0]);
        serve(&process_peer); _exit(0);
    }
    close(process_peer.command[0]); close(process_peer.reply[1]);
    require(byte_read(process_peer.reply[0]) == 0x7a,"process ready");
    /* Fork finishes before pthread creation; never fork a multithreaded parent. */
    require(pipe(thread_peer.command) == 0 && pipe(thread_peer.reply) == 0,"thread pipes");
    int error = pthread_create(&thread_peer.thread,NULL,thread_main,&thread_peer);
    if (error) errno = error;
    require(error == 0,"pthread create");
    require(byte_read(thread_peer.reply[0]) == 0x7a,"thread ready");
}
static void peers_stop(void) {
    byte_write(thread_peer.command[1],0);
    int error = pthread_join(thread_peer.thread,NULL); if (error) errno = error;
    require(error == 0,"pthread join");
    close(thread_peer.command[0]); close(thread_peer.command[1]);
    close(thread_peer.reply[0]); close(thread_peer.reply[1]);
    byte_write(process_peer.command[1],0); int status;
    require(waitpid(process_peer.pid,&status,0) == process_peer.pid &&
            WIFEXITED(status) && WEXITSTATUS(status) == 0,"process exit");
    close(process_peer.command[1]); close(process_peer.reply[0]);
}
static void action(unsigned mode) {
    switch (mode) {
    case 0: __asm__ volatile("" ::: "memory"); break;
    case 1: require(syscall(SYS_getpid) > 0,"getpid"); break;
    case 2:
        require(mprotect(protected_page,4096,PROT_READ) == 0,"protect R");
        require(mprotect(protected_page,4096,PROT_READ|PROT_WRITE) == 0,"protect RW"); break;
    case 3:
        require(mprotect(protected_page,4096,PROT_READ|PROT_WRITE) == 0,"noop RW");
        require(mprotect(protected_page,4096,PROT_READ|PROT_WRITE) == 0,"noop RW twice"); break;
    case 4: {
        void *p = mmap(NULL,65536,PROT_NONE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
        require(p != MAP_FAILED,"map none"); require(munmap(p,65536) == 0,"unmap none"); break;
    }
    case 5: case 6: {
        struct peer *p = mode == 5 ? &thread_peer : &process_peer;
        byte_write(p->command[1],1); require(byte_read(p->reply[0]) == 1,"peer response"); break;
    }
    default: require(0,"mode");
    }
}
static uint64_t work(unsigned mode, const void *p, unsigned points, size_t stride, unsigned count) {
    uint64_t sum = 0;
    for (unsigned round = 0; round < count; ++round) {
        action(mode);
        for (unsigned i = 0; i < points; ++i)
            sum += *(const volatile uint64_t *)((const char *)p + (size_t)i*stride);
    }
    return sum;
}
static void group(unsigned points, size_t stride) {
    size_t span = (size_t)points * stride; void *p = NULL;
    if (span) {
        /* Parent working pages are created after fork: the peer never owns their PTEs. */
        p = mmap(NULL,span,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
        require(p != MAP_FAILED,"working map");
        for (unsigned i = 0; i < points; ++i)
            *(volatile uint64_t *)((char *)p+(size_t)i*stride) = i+1;
    }
    printf("MICRO_WORKSET {\"points\":%u,\"stride\":%zu,\"base\":\"%p\",\"span\":%zu}\n",points,stride,p,span);
    uint64_t per_round = (uint64_t)points*(points+1)/2;
    for (unsigned mode = 0; mode < sizeof(names)/sizeof(names[0]); ++mode) {
        require(work(mode,p,points,stride,64) == per_round*64,"warmup checksum");
        printf("MICRO_BEGIN p%u_s%zu_%s\n",points,stride,names[mode]);
        uint64_t start = now(), sum = work(mode,p,points,stride,rounds), ns = now()-start;
        require(sum == per_round*rounds && ns > 0,"timed checksum"); sink = sum;
        printf("MICRO_RESULT {\"case\":\"p%u_s%zu_%s\",\"sample\":%u,\"ns\":%" PRIu64
               ",\"operations\":%u,\"loads\":%" PRIu64 ",\"bytes\":%zu,\"check\":\"%016" PRIx64 "\"}\n",
               points,stride,names[mode],sample,ns,rounds,(uint64_t)points*rounds,span,sum);
    }
    if (span) require(munmap(p,span) == 0,"working unmap");
}
int main(int argc, char **argv) {
    require(argc == 3,"usage: probe SAMPLE ROUNDS"); sample = number(argv[1]); rounds = number(argv[2]);
    setvbuf(stdout,NULL,_IOLBF,0);
    cpu_set_t set; CPU_ZERO(&set); CPU_SET(0,&set);
    require(sched_setaffinity(0,sizeof(set),&set) == 0 && sched_getcpu() == 0,"pin CPU 0");
    require(prctl(PR_SET_THP_DISABLE,1,0,0,0) == 0,"disable THP");
    printf("MICRO_META {\"sample\":%u,\"rounds\":%u,\"page_size\":%ld,\"cpu\":0,\"thp_disabled\":true}\n",sample,rounds,sysconf(_SC_PAGESIZE));
    peers_start();
    protected_page = mmap(NULL,65536,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    require(protected_page != MAP_FAILED,"protected map"); memset(protected_page,7,65536);
    group(0,16384); group(16,16384); group(64,16384); group(256,16384); group(64,4096);
    require(*(volatile unsigned char *)protected_page == 7,"protected contents");
    require(munmap(protected_page,65536) == 0,"protected unmap"); peers_stop();
    puts("MICRO_ALL_PASSED"); return 0;
}
