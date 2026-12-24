// Build with target musl-gcc -static -O2. Run as root in a disposable guest.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#ifndef CLONE_NEWTIME
#define CLONE_NEWTIME 0x80
#endif
#define CHECK(expr) do { if (!(expr)) { \
    dprintf(2, "FAIL line %d %s errno=%d\n", __LINE__, #expr, errno); \
    _exit(1); } } while (0)

static long long millis(clockid_t clock)
{
    struct timespec ts;
    CHECK(!clock_gettime(clock, &ts));
    return ts.tv_sec * 1000LL + ts.tv_nsec / 1000000;
}

static void check_clocks(long long difference)
{
    long long delta = millis(CLOCK_BOOTTIME) - millis(CLOCK_MONOTONIC);
    CHECK(llabs(delta - difference) < 200);
}

static void write_offsets(const char *text, int error)
{
    int fd = open("/proc/self/timens_offsets", O_WRONLY | O_TRUNC);
    CHECK(fd >= 0);
    ssize_t n = write(fd, text, strlen(text));
    if (error)
        CHECK(n == -1 && errno == error);
    else
        CHECK(n == (ssize_t)strlen(text));
    CHECK(!close(fd));
}

static void reap(pid_t pid)
{
    int status;
    CHECK(pid > 0 && waitpid(pid, &status, 0) == pid);
    CHECK(WIFEXITED(status) && !WEXITSTATUS(status));
}

int main(int argc, char **argv)
{
    if (argc > 1) {
        check_clocks(7750);
        return 0;
    }
    int original = open("/proc/self/ns/time", O_RDONLY);
    CHECK(original >= 0 && !unshare(CLONE_NEWTIME));
    int staged = open("/proc/self/ns/time_for_children", O_RDONLY);
    struct stat before, after;
    CHECK(staged >= 0 && !fstat(original, &before) && !fstat(staged, &after));
    CHECK(before.st_ino != after.st_ino);
    write_offsets("monotonic 3 250000000\nboottime 11 0\n", 0);
    write_offsets("1 8 0\n7 -1 -1", EINVAL);
    check_clocks(0);
    pid_t child = fork();
    if (!child) {
        check_clocks(7750);
        CHECK(!setns(original, CLONE_NEWTIME));
        check_clocks(0);
        _exit(0);
    }
    reap(child);
    write_offsets("1 1 0", EACCES);
    check_clocks(0);
    CHECK(!setns(staged, 0));
    check_clocks(7750);
    CHECK(!setns(original, 0));
    check_clocks(0);
    // An exec after unshare must enter the staged namespace even without fork.
    child = fork();
    if (!child) {
        CHECK(!unshare(CLONE_NEWTIME));
        write_offsets("7 7 750000000", 0);
        execl(argv[0], argv[0], "after-exec", (char *)0);
        _exit(2);
    }
    reap(child);
    puts("PASS time namespace staging, fork, freeze, setns and exec");
    return 0;
}
