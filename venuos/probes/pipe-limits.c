// Run as root in a disposable guest. Restore global limits even on failure.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <unistd.h>

#define SOFT "/proc/sys/fs/pipe-user-pages-soft"
#define HARD "/proc/sys/fs/pipe-user-pages-hard"
#define CHECK(x) do { if (!(x)) { perror(#x); return __LINE__; } } while (0)

static long read_limit(const char *path)
{
    char buf[32] = {};
    int fd = open(path, O_RDONLY);
    if (fd < 0) return -1;
    int len = read(fd, buf, sizeof(buf)-1);
    close(fd);
    return len > 0 ? strtol(buf, NULL, 10) : -1;
}

static int set_limit(const char *path, long value)
{
    int fd = open(path, O_WRONLY);
    if (fd < 0) return -1;
    int written = dprintf(fd, "%ld\n", value);
    return close(fd) || written <= 0 ? -1 : 0;
}

static int test_limits(void)
{
    int first[2], second[2], extra[2];
    CHECK(setuid(12345) == 0);
    CHECK(pipe(first) == 0);
    CHECK(fcntl(first[0], F_GETPIPE_SZ) == 65536);
    CHECK(pipe(second) == 0);
    CHECK(fcntl(second[0], F_GETPIPE_SZ) == 8192);
    CHECK(fcntl(second[0], F_SETPIPE_SZ, 16384) == -1 && errno == EPERM);
    int copy = dup(first[1]);
    CHECK(copy >= 0);
    close(first[0]);
    close(first[1]);
    CHECK(pipe(extra) == -1 && errno == EPERM);
    close(copy);
    CHECK(fcntl(second[0], F_SETPIPE_SZ, 16384) == 16384);
    CHECK(fcntl(second[1], F_SETPIPE_SZ, 4096) == 4096);
    CHECK(pipe(extra) == 0);
    return 0;
}

int main(void)
{
    long soft = read_limit(SOFT), hard = read_limit(HARD);
    CHECK(soft >= 0 && hard >= 0);
    int status = -1;
    if (!set_limit(SOFT, 16) && !set_limit(HARD, 18)) {
        pid_t pid = fork();
        if (!pid) _exit(test_limits());
        if (pid > 0 && waitpid(pid, &status, 0) != pid) status = -1;
    }
    int a = set_limit(SOFT, soft), b = set_limit(HARD, hard);
    CHECK(!a && !b && status == 0);
    puts("pipe-limits OK");
    return 0;
}
