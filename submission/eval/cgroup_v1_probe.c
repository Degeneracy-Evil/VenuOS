// Run as root inside a fresh VenuOS QEMU snapshot only. Build with -static -pthread.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <sys/xattr.h>
#include <unistd.h>

#define CHECK(expr) do {                                                     \
    if (!(expr)) {                                                           \
        fprintf(stderr, "FAIL line %d: %s (errno %d)\n", __LINE__, #expr, errno); \
        exit(1);                                                             \
    }                                                                        \
} while (0)

static const char *read_text(const char *path)
{
    static char buf[4096];
    int fd = open(path, O_RDONLY);
    CHECK(fd >= 0);
    ssize_t n = read(fd, buf, sizeof(buf) - 1);
    CHECK(n >= 0);
    buf[n] = 0;
    CHECK(close(fd) == 0);
    return buf;
}

static void write_text(const char *path, const char *value)
{
    int fd = open(path, O_WRONLY | O_TRUNC);
    CHECK(fd >= 0);
    size_t len = strlen(value);
    CHECK(write(fd, value, len) == (ssize_t)len);
    CHECK(close(fd) == 0);
}

static int count(void)
{
    return atoi(read_text("one/a/pids.current"));
}

static void named_hierarchy(void)
{
    char value[8];
    CHECK(mount("none", "one", "cgroup", 0, "none") < 0 && errno == EINVAL);
    CHECK(!mount("none", "one", "cgroup", 0, "none,name=probe"));
    CHECK(!mount("none", "two", "cgroup", 0, "xattr,none,name=probe"));
    write_text("one/notify_on_release", "1");
    CHECK(!mkdir("one/foo", 0755));
    CHECK(!strcmp(read_text("two/foo/notify_on_release"), "1\n"));
    CHECK(!setxattr("two/foo", "trusted.test", "a", 1, XATTR_CREATE));
    CHECK(setxattr("one/foo", "trusted.b", "b", 1, 0) < 0 && errno == EOPNOTSUPP);
    CHECK(getxattr("two/foo", "trusted.test", value, sizeof(value)) == 1 && value[0] == 'a');
    write_text("two/foo/tasks", "0");
    CHECK(atoi(read_text("one/foo/tasks")) == getpid());
    CHECK(strstr(read_text("/proc/self/cgroup"), ":name=probe:/foo\n"));
    CHECK(rmdir("one/foo") < 0 && errno == EBUSY);
    write_text("one/cgroup.procs", "0");
    CHECK(!rmdir("two/foo"));
    CHECK(!umount("one"));
    CHECK(!umount("two"));
    puts("PHASE named ok");
}

static void attributes(void)
{
    char value[8];
    CHECK(!setxattr("one/a", "trusted.foo", "dir", 3, XATTR_CREATE));
    CHECK(!setxattr("one/a/tasks", "trusted.foo", "ctl", 3, XATTR_CREATE));
    CHECK(getxattr("one/a", "trusted.foo", value, sizeof(value)) == 3);
    CHECK(!memcmp(value, "dir", 3));
    CHECK(getxattr("one/a/tasks", "trusted.foo", value, sizeof(value)) == 3);
    CHECK(!memcmp(value, "ctl", 3));
    CHECK(!removexattr("one/a", "trusted.foo"));
    CHECK(getxattr("one/a", "trusted.foo", value, sizeof(value)) < 0 && errno == ENODATA);
    puts("PHASE xattr ok");
}

static atomic_int ready, stop;

static void *worker(void *arg)
{
    atomic_store(&ready, 1);
    while (!atomic_load(&stop))
        usleep(5000);
    return arg;
}

static void threads(void)
{
    for (int i = 0; i <= 20; i++) {
        pthread_t thr;
        atomic_store(&ready, 0);
        atomic_store(&stop, 0);
        CHECK(!pthread_create(&thr, NULL, worker, NULL));
        while (!atomic_load(&ready))
            usleep(1000);
        CHECK(count() == 2);
        if (!i) {
            write_text("one/tasks", "0");
            CHECK(count() == 1);
            write_text("one/cgroup.procs", "0");
            CHECK(count() == 0);
            write_text("one/a/b/cgroup.procs", "0");
            CHECK(count() == 2);
        }
        atomic_store(&stop, 1);
        CHECK(!pthread_join(thr, NULL));
        CHECK(count() == 1);
    }
    puts("PHASE threads ok");
}

static void limits(void)
{
    write_text("one/a/pids.max", "1");
    for (int i = 0; i < 10; i++) {
        pid_t pid = fork();
        if (!pid)
            _exit(43);
        CHECK(pid < 0 && errno == EAGAIN);
    }
    CHECK(atoi(read_text("one/a/b/pids.current")) == 1);
    write_text("one/a/pids.max", "2");
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid)
        _exit(count() == 2 && strstr(read_text("/proc/self/cgroup"), ":pids:/a/b\n") ? 0 : 2);
    int status;
    CHECK(waitpid(pid, &status, 0) == pid && status == 0);
    CHECK(count() == 1);
    write_text("one/tasks", "0");
    CHECK(count() == 0);
    puts("PHASE pids ok");
}

static void namespaces(void)
{
    CHECK(!mount("none", "one", "cgroup", 0, "none,name=outer"));
    CHECK(!mkdir("one/o", 0755));
    write_text("one/o/tasks", "0");
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        CHECK(!unshare(CLONE_NEWCGROUP));
        CHECK(!strstr(read_text("/proc/self/cgroup"), "name=outer"));
        CHECK(!mount("none", "two", "cgroup", 0, "none,name=outer"));
        CHECK(!mkdir("two/i", 0755));
        write_text("two/i/tasks", "0");
        CHECK(strstr(read_text("/proc/self/cgroup"), ":name=outer:/i\n"));
        write_text("two/tasks", "0");
        CHECK(!rmdir("two/i"));
        CHECK(!umount("two"));
        _exit(0);
    }
    int status;
    CHECK(waitpid(pid, &status, 0) == pid && status == 0);
    CHECK(strstr(read_text("/proc/self/cgroup"), ":name=outer:/o\n"));
    write_text("one/tasks", "0");
    CHECK(!rmdir("one/o"));
    CHECK(!umount("one"));
    puts("PHASE namespace ok");
}

int main(void)
{
    char tmp[] = "/tmp/cgroup-probe.XXXXXX";
    CHECK(mkdtemp(tmp) && !chdir(tmp));
    CHECK(!mkdir("one", 0755));
    CHECK(!mkdir("two", 0755));
    char *orig = strdup(read_text("/proc/self/cgroup"));
    CHECK(orig);
    named_hierarchy();
    CHECK(!mount("none", "one", "cgroup", 0, "xattr,pids"));
    CHECK(mount("none", "two", "cgroup", 0, "pids,cpu") < 0 && errno == EBUSY);
    CHECK(!mkdir("one/a", 0755));
    CHECK(!mkdir("one/a/b", 0755));
    attributes();
    write_text("one/a/b/cgroup.procs", "0");
    CHECK(atoi(read_text("one/a/b/tasks")) == getpid());
    CHECK(count() == 1);
    CHECK(strstr(read_text("/proc/self/cgroup"), orig));
    CHECK(!rename("one/a", "one/d"));
    CHECK(strstr(read_text("/proc/self/cgroup"), ":pids:/d/b\n"));
    CHECK(!rename("one/d", "one/a"));
    threads();
    limits();
    CHECK(!rmdir("one/a/b"));
    CHECK(!rmdir("one/a"));
    CHECK(!umount("one"));
    CHECK(!strcmp(read_text("/proc/self/cgroup"), orig));
    free(orig);
    namespaces();
    CHECK(!rmdir("one") && !rmdir("two"));
    CHECK(!chdir("/") && !rmdir(tmp));
    return 0;
}
