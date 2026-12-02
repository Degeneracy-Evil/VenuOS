#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static void require(int ok, const char *why) {
    if (!ok) { perror(why); exit(2); }
}
static uint64_t now(void) {
    struct timespec ts;
    require(clock_gettime(CLOCK_MONOTONIC, &ts) == 0, "clock");
    return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}
static int stat_file(const char *path) {
    struct stat st;
    return syscall(SYS_newfstatat, AT_FDCWD, path, &st, 0) == 0 && st.st_size == 7;
}
int main(void) {
    size_t sizes[] = {8, 96, 220, 732};
    enum { count = 4, rounds = 5, iterations = 4096 };
    _Alignas(256) char paths[count][1024];
    cpu_set_t cpu;
    CPU_ZERO(&cpu); CPU_SET(0, &cpu);
    require(sched_setaffinity(0, sizeof(cpu), &cpu) == 0, "affinity");
    require(chdir("/tmp") == 0, "chdir");
    for (int i = 0; i < count; ++i) {
        size_t len = sizes[i];
        size_t prefix = (len > 250) ? len - 200 : 0;
        for (size_t j = 0; j < prefix; ++j) paths[i][j] = (j % 2 == 0) ? '.' : '/';
        memset(paths[i] + prefix, 'a' + i, len - prefix);
        paths[i][len] = 0;
        int fd = open(paths[i], O_CREAT | O_TRUNC | O_WRONLY, 0600);
        require(fd >= 0 && write(fd, "1234567", 7) == 7 && close(fd) == 0, "create");
        require(stat_file(paths[i]), "warm stat");
    }
    size_t page = sysconf(_SC_PAGESIZE);
    char *area = mmap(NULL, 3 * page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    require(area != MAP_FAILED && mprotect(area + 2 * page, page, PROT_NONE) == 0, "guard");
    size_t n = strlen(paths[1]) + 1;
    memcpy(area + 2 * page - n, paths[1], n);
    require(stat_file(area + 2 * page - n), "NUL before guard");
    memcpy(area + page - n/2, paths[1], n);
    require(stat_file(area + page - n/2), "cross-page name");
    struct stat st;
    memset(area + 2 * page - 64, 'x', 64);
    errno = 0;
    require(syscall(SYS_newfstatat, AT_FDCWD, area + 2 * page - 64, &st, 0) == -1 && errno == EFAULT, "unterminated guard");
    require(munmap(area, 3 * page) == 0, "unmap");
    for (int r = 0; r < rounds; ++r) {
        for (int j = 0; j < count; ++j) {
            int i = (r + j) % count;
            uint64_t begin = now();
            for (int k = 0; k < iterations; ++k) require(stat_file(paths[i]), "timed stat");
            printf("CSTRING %zu %d %d %llu\n", sizes[i], r, iterations,
                   (unsigned long long)(now() - begin));
        }
    }
    puts("CSTRING_OK");
    return 0;
}
