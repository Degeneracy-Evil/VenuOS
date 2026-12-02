#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <pthread.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

enum { pages = 4096, page = 4096, bytes = pages * page };
static unsigned char buffer[65536];
static volatile const unsigned char *mapping;
static pthread_barrier_t ready, start;
struct job { int id, count; uint64_t sum, end; };

static void require(int cond, const char *what) {
    if (!cond) { perror(what); fflush(NULL); _Exit(2); }
}
static uint64_t now(void) {
    struct timespec t;
    require(clock_gettime(CLOCK_MONOTONIC, &t) == 0, "clock");
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}
static uint64_t faults(void) {
    FILE *fp = fopen("/proc/vmstat", "r");
    require(fp != NULL, "vmstat");
    char k[128]; uint64_t v;
    while (fscanf(fp, "%127s %" SCNu64, k, &v) == 2) {
        if (!strcmp(k, "pgfault")) { fclose(fp); return v; }
    }
    require(0, "pgfault"); return 0;
}
static void *worker(void *arg) {
    struct job *j = arg;
    cpu_set_t mask;
    CPU_ZERO(&mask); CPU_SET(j->id, &mask);
    require(sched_setaffinity(0, sizeof(mask), &mask) == 0, "worker affinity");
    pthread_barrier_wait(&ready);
    pthread_barrier_wait(&start);
    uint64_t sum = 0;
    for (int i = j->id * pages / j->count; i < (j->id + 1) * pages / j->count; i++)
        sum += mapping[i * page];
    j->end = now();
    j->sum = sum;
    return NULL;
}
static void window(int input) {
    struct stat st;
    require(fstat(input, &st) == 0, "stat input");
    char cmd[128]; int n = snprintf(cmd, sizeof(cmd), "8 %ju %ju\n", (uintmax_t)st.st_dev, (uintmax_t)st.st_ino);
    int fd = open("/sys/kernel/debug/tracing/fault_metrics_window", O_WRONLY);
    require(fd >= 0 && write(fd, cmd, n) == n && close(fd) == 0, "open metrics window");
}
static void report(void) {
    sleep(9);
    int fd = open("/sys/kernel/debug/tracing/fault_metrics_report", O_RDONLY);
    require(fd >= 0, "read metrics");
    ssize_t n;
    while ((n = read(fd, buffer, sizeof(buffer))) > 0) require(fwrite(buffer, 1, n, stdout) == (size_t)n, "report");
    require(n == 0 && close(fd) == 0, "finish metrics");
}
int main(int argc, char **argv) {
    int profile = argc > 1 && strcmp(argv[1], "profile") == 0;
    int fd = open("/fault-data", O_RDONLY);
    require(fd >= 0, "input");
    setvbuf(stdout, NULL, _IOLBF, 0);
    for (int round = 0; round < (profile ? 2 : 3); round++) for (int idx = 0; idx < 2; idx++) {
        int n = ((round + idx) % 2 == 0) ? 1 : 8;
        for (int off = 0; off < bytes; off += sizeof(buffer))
            require(pread(fd, buffer, sizeof(buffer), off) == sizeof(buffer), "warm");
        mapping = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_PRIVATE, fd, 0);
        require(mapping != MAP_FAILED, "mmap");
        struct job jobs[8] = {0};
        pthread_t threads[8];
        require(pthread_barrier_init(&ready, NULL, n+1)==0 && pthread_barrier_init(&start, NULL, n+1)==0, "init barrier");
        for (int i=0; i<n; i++) {
            jobs[i].id=i; jobs[i].count=n;
            require(pthread_create(&threads[i],NULL,worker,&jobs[i])==0, "create worker");
        }
        pthread_barrier_wait(&ready);
        uint64_t before = faults();
        if (profile) window(fd);
        uint64_t begin = now();
        pthread_barrier_wait(&start);
        uint64_t end=0, sum=0;
        for (int i=0;i<n;i++) {
            require(pthread_join(threads[i],NULL)==0,"join");
            if (jobs[i].end > end) end=jobs[i].end;
            sum += jobs[i].sum;
        }
        uint64_t expected=0;
        for (int i=0;i<pages;i++) expected+=i%251+1;
        require(sum==expected && end>=begin,"checksum");
        printf("FAULT_PLAN n=%d round=%d ns=%" PRIu64 " pgfault=%" PRIu64 " sum=%" PRIu64 "\n",n,round,end-begin,faults()-before,sum);
        if (profile) report();
        require(munmap((void *)mapping,bytes)==0,"munmap");
        pthread_barrier_destroy(&start); pthread_barrier_destroy(&ready);
    }
    puts("FAULT_PLAN_PASS"); return 0;
}
