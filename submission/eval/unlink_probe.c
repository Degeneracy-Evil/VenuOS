// Run in the guest. Only time removal of previously created tmpfs entries.
#define _GNU_SOURCE
#include <assert.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

enum { COUNT = 256 };

static uint64_t now_ns(void)
{
    struct timespec t;
    assert(!clock_gettime(CLOCK_MONOTONIC, &t));
    return (uint64_t)t.tv_sec * 1000000000ull + t.tv_nsec;
}

static void run(int depth, int directory)
{
    const char *prefix = depth ? "a/b/c/d/e/f/g/h/" : "";
    static char names[COUNT][64];
    for (int i = 0; i < COUNT; ++i)
        snprintf(names[i], sizeof names[i], "%stest%d", prefix, i);
    for (int round = 0; round < 3; ++round) {
        for (int i = 0; i < COUNT; ++i) {
            if (directory) {
                assert(!mkdir(names[i], 0700));
            } else {
                int fd = open(names[i], O_CREAT | O_EXCL | O_RDWR, 0600);
                assert(fd >= 0 && !close(fd));
            }
        }
        uint64_t start = now_ns();
        for (int i = 0; i < COUNT; ++i)
            assert(!unlinkat(AT_FDCWD, names[i], directory ? AT_REMOVEDIR : 0));
        uint64_t elapsed = now_ns() - start;
        printf("remove depth=%d dir=%d ns/op=%llu\n", depth, directory,
               (unsigned long long)(elapsed / COUNT));
    }
}

int main(void)
{
    char temp[] = "/tmp/remove-XXXXXX";
    const char *paths[] = {"a", "a/b", "a/b/c", "a/b/c/d", "a/b/c/d/e",
                           "a/b/c/d/e/f", "a/b/c/d/e/f/g", "a/b/c/d/e/f/g/h"};
    assert(mkdtemp(temp) && !chdir(temp));
    for (int i = 0; i < 8; ++i)
        assert(!mkdir(paths[i], 0700));
    for (int dir = 0; dir < 2; ++dir) {
        run(0, dir);
        run(8, dir);
    }
    for (int i = 7; i >= 0; --i)
        assert(!rmdir(paths[i]));
    assert(!chdir("/") && !rmdir(temp));
    puts("remove OK");
}
