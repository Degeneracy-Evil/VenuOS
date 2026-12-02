#define _GNU_SOURCE
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

static void check(int ok, const char *name) {
    if (!ok) { perror(name); exit(2); }
}
static uint64_t now_ns(void) {
    struct timespec ts;
    check(clock_gettime(CLOCK_MONOTONIC, &ts) == 0, "clock_gettime");
    return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}
static unsigned char *map_file(int fd) {
    void *p = mmap(NULL, 4096, PROT_READ, MAP_SHARED, fd, 0);
    check(p != MAP_FAILED, "mmap");
    return p;
}
int main(void) {
    enum { FILES = 256, REPS = 2048 };
    int fds[FILES];
    unsigned char *held[FILES];
    const int sizes[] = { 1, 64, FILES };
    check(mkdir("/registry-probe", 0700) == 0 && chdir("/registry-probe") == 0, "probe directory");
    for (int i=0; i<FILES; i++) {
        char name[32];
        snprintf(name, sizeof(name), "file-%03d", i);
        fds[i] = open(name, O_CREAT | O_EXCL | O_RDWR, 0600);
        unsigned char byte = i;
        check(fds[i] >= 0 && ftruncate(fds[i], 4096) == 0 && write(fds[i], &byte, 1) == 1, "create");
    }
    for (int round=0; round<5; round++) {
        for (int k=0; k<3; k++) {
            int count = sizes[(round+k)%3];
            for (int i=0; i<count; i++) {
                held[i] = map_file(fds[i]);
                check(*held[i] == i, "initial byte");
            }
            unsigned sum = 0, expected = 0;
            uint64_t start = now_ns();
            for (int i=0; i<REPS; i++) {
                int file = (i*37)%count;
                unsigned char *p = map_file(fds[file]);
                sum += *p;
                expected += file;
                check(munmap(p, 4096) == 0, "munmap transient");
            }
            uint64_t elapsed = now_ns()-start;
            check(sum == expected, "timed bytes");
            printf("REGISTRY %d %d %llu\n", count, round, (unsigned long long)elapsed);
            for (int i=0; i<count; i++) {
                check(*held[i] == i && munmap(held[i], 4096) == 0, "retire mappings");
            }
        }
    }
    for (int i=0; i<FILES; i++) check(close(fds[i]) == 0, "close");
    puts("REGISTRY_OK");
    return 0;
}
