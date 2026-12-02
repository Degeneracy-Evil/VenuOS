#define _GNU_SOURCE
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { page = 4096, huge = 2 * 1024 * 1024, pages = 1024 };
static void require(int ok, const char *op) {
    if (!ok) {
        perror(op);
        _Exit(2);
    }
}
static uint64_t now(void) {
    struct timespec ts;
    require(clock_gettime(CLOCK_MONOTONIC, &ts) == 0, "clock");
    return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}
static unsigned char value(size_t i) {
    return (unsigned char)(1 + i % 251);
}
static void child_ok(pid_t child) {
    int status;
    require(child > 0 && waitpid(child, &status, 0) == child &&
            WIFEXITED(status) && WEXITSTATUS(status) == 0, "child");
}
static void huge_cow_and_split(void) {
    unsigned char *raw = mmap(NULL, 2 * huge, PROT_READ | PROT_WRITE,
                              MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    require(raw != MAP_FAILED, "mmap huge");
    unsigned char *p = (void *)(((uintptr_t)raw + huge - 1) & ~(uintptr_t)(huge - 1));
    require(madvise(p, huge, MADV_HUGEPAGE) == 0, "huge advice");
    require(madvise(p, huge, MADV_DONTNEED) == 0, "clear huge");
    size_t x = 43 * page + 71, y = 192 * page + 13, z = 470 * page + 33;
    p[x] = 3; p[y] = 5; p[z] = 7;
    pid_t child = fork();
    if (child == 0) {
        p[y] = 19;
        require(p[x] == 3 && p[y] == 19 && p[z] == 7, "huge COW");
        _Exit(0);
    }
    child_ok(child);
    require(p[y] == 5, "parent huge COW");
    require(munmap(raw, 2 * huge) == 0, "unmap inherited huge");
    raw = mmap(NULL, 2 * huge, PROT_READ | PROT_WRITE,
               MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    require(raw != MAP_FAILED, "mmap split fixture");
    p = (void *)(((uintptr_t)raw + huge - 1) & ~(uintptr_t)(huge - 1));
    require(madvise(p, huge, MADV_HUGEPAGE) == 0, "split huge advice");
    p[x] = 3; p[y] = 5; p[z] = 7;
    require(mprotect(p + 191 * page, page, PROT_READ) == 0, "split huge");
    require(mprotect(p + 191 * page, page, PROT_READ | PROT_WRITE) == 0, "restore sibling");
    require(madvise(p + 192 * page, page, MADV_DONTNEED) == 0, "discard split leaf");
    require(p[x] == 3 && p[y] == 0 && p[z] == 7, "split siblings");
    p[y] = 27;
    require(p[y] == 27 && p[x] == 3 && p[z] == 7, "split refault");
    require(munmap(raw, 2 * huge) == 0, "unmap huge");
}
int main(void) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    huge_cow_and_split();
    puts("FAULTWALK_COW_SPLIT_OK");
    for (int r = 0; r < 5; r++) {
        size_t bytes = pages * page;
        unsigned char *p = mmap(NULL, bytes, PROT_READ | PROT_WRITE,
                                MAP_ANONYMOUS | MAP_PRIVATE, -1, 0);
        require(p != MAP_FAILED, "mmap base");
        require(madvise(p, bytes, MADV_NOHUGEPAGE) == 0, "base advice");
        require(madvise(p, bytes, MADV_DONTNEED) == 0, "discard base");
        uint64_t begin = now();
        for (size_t i = 0; i < pages; i++) p[i * page + 127] = value(i);
        uint64_t elapsed = now() - begin;
        printf("FRESH_ROUND %d %" PRIu64 "\n", r, elapsed);
        pid_t child = fork();
        if (child == 0) {
            begin = now();
            for (size_t i = 0; i < pages; i++) p[i * page + 127]++;
            elapsed = now() - begin;
            for (size_t i = 0; i < pages; i++)
                require(p[i * page + 127] == value(i) + 1, "COW contents");
            printf("COW_ROUND %d %" PRIu64 "\n", r, elapsed);
            _Exit(0);
        }
        child_ok(child);
        for (size_t i = 0; i < pages; i++)
            require(p[i * page + 127] == value(i), "parent contents");
        require(munmap(p, bytes) == 0, "unmap base");
    }
    puts("FAULTWALK_OK");
    return 0;
}
