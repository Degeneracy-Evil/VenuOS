#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <grp.h>
#include <sched.h>
#include <stdio.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) { fprintf(stderr, "%d: %s (%s)\n", __LINE__, #x, strerror(errno)); return 1; } } while (0)

static int put(const char *path, const char *s) {
    int fd = open(path, O_WRONLY);
    if (fd < 0) return -1;
    ssize_t n = write(fd, s, strlen(s));
    int e = errno;
    close(fd);
    errno = e;
    return n == (ssize_t)strlen(s) ? 0 : -1;
}

int main(void) {
    CHECK(geteuid() == 0 && getegid() == 0);
    CHECK(unshare(CLONE_NEWUSER) == 0);
    CHECK(getuid() == 65534 && getgid() == 65534);
    CHECK(put("/proc/self/uid_map", "2 0 2\n3 2 1\n") < 0 && errno == EINVAL);
    CHECK(put("/proc/self/uid_map", "100 0 1\n") == 0);
    CHECK(getuid() == 100 && getgid() == 65534);
    CHECK(put("/proc/self/setgroups", "deny") == 0);
    CHECK(put("/proc/self/gid_map", "200 0 1\n") == 0);
    CHECK(getgid() == 200);
    CHECK(setuid(0) < 0 && errno == EINVAL);
    pid_t p = fork();
    CHECK(p >= 0);
    if (!p) {
        CHECK(geteuid() == 100 && getegid() == 200);
        CHECK(put("/proc/self/uid_map", "1 0 1\n") < 0 && errno == EPERM);
        CHECK(put("/proc/self/setgroups", "allow") < 0 && errno == EPERM);
        CHECK(setgroups(0, NULL) < 0 && errno == EPERM);
        CHECK(unshare(CLONE_NEWUSER) == 0);
        CHECK(put("/proc/self/uid_map", "300 100 1\n") == 0);
        CHECK(getuid() == 300 && getgid() == 65534);
        _exit(0);
    }
    int st;
    CHECK(waitpid(p, &st, 0) == p && st == 0 && getuid() == 100);
    puts("user-maps OK");
    return 0;
}
