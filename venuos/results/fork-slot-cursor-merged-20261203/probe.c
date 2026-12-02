#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { PAGES = 10000, STRIDE = 4096, REPS = 7 };

static void fail(const char *operation) {
    perror(operation);
    exit(1);
}

static uint64_t now(void) {
    struct timespec tv;
    if (clock_gettime(CLOCK_MONOTONIC, &tv)) fail("clock_gettime");
    return (uint64_t)tv.tv_sec * UINT64_C(1000000000) + tv.tv_nsec;
}

static unsigned char pattern(size_t page) {
    return (unsigned char)(1 + page % 251);
}

static void trial(volatile unsigned char *area, const char *name, int cow, int index) {
    uint64_t start = now();
    pid_t child = fork();
    if (child == -1) fail("fork");
    if (!child) {
        if (cow) {
            for (size_t i = 0; i < PAGES; i++) {
                volatile unsigned char *p = area + i * STRIDE;
                if (*p != pattern(i)) _exit(30);
                *p = pattern(i) ^ 0xff;
            }
            for (size_t i = 0; i < PAGES; i++) {
                unsigned char expected = pattern(i) ^ 0xff;
                if (area[i * STRIDE] != expected) _exit(31);
            }
        }
        _exit(0);
    }
    uint64_t returned = now();
    int status = 0;
    pid_t reaped;
    do { reaped = waitpid(child, &status, 0); } while (reaped < 0 && errno == EINTR);
    uint64_t completed = now();
    if (reaped != child || !WIFEXITED(status) || WEXITSTATUS(status)) {
        fprintf(stderr, "waitpid failure case=%s pid=%ld status=%d\n", name, (long)reaped, status);
        exit(1);
    }
    if (area) {
        for (size_t i = 0; i < PAGES; i++)
            if (area[i * STRIDE] != pattern(i)) { fprintf(stderr, "parent mismatch at %zu\n", i); exit(1); }
    }
    printf("FORK_ROW %s %d %d %" PRIu64 " %" PRIu64 "\n", name, index, area ? PAGES : 0,
           returned - start, completed - start);
}

int main(void) {
    if (sysconf(_SC_PAGESIZE) != STRIDE) { fputs("unsupported base page size\n", stderr); return 1; }
    if (prctl(PR_SET_THP_DISABLE, 1L, 0L, 0L, 0L) != 0 ||
        prctl(PR_GET_THP_DISABLE, 0L, 0L, 0L, 0L) != 1) fail("THP policy");
    for (int i = 0; i < REPS; i++) trial(NULL, "empty", 0, i);
    size_t bytes = (size_t)PAGES * STRIDE;
    volatile unsigned char *area = mmap(NULL, bytes, PROT_READ | PROT_WRITE,
                                         MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (area == MAP_FAILED) fail("mmap");
    if (madvise((void *)area, bytes, MADV_NOHUGEPAGE)) fail("MADV_NOHUGEPAGE");
    for (size_t i = 0; i < PAGES; i++) area[i * STRIDE] = pattern(i);
    // Alternate cases. For each sample undo the parent's read-only COW PTEs
    // left by the preceding fork outside both timing windows.
    for (int rep = 0; rep < REPS; rep++) {
        for (int round = 0; round < 2; round++) {
            int cow = (round + rep) % 2;
            for (size_t i = 0; i < PAGES; i++) area[i * STRIDE] = pattern(i);
            trial(area, cow ? "cow" : "exit", cow, rep);
        }
    }
    if (munmap((void *)area, bytes)) fail("munmap");
    puts("FORK_PROBE_OK");
    return 0;
}
