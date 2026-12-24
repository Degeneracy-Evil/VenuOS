// Build with the target musl-gcc -static -O2. Run as root in a disposable guest.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <sched.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    dprintf(2, "FAIL line %d %s errno=%d\n", __LINE__, #expr, errno); \
    _exit(1); } } while (0)
#define ROOT "/tmp/cgcpu"
#define P ROOT "/parent"
#define L P "/leaf"

static void put(const char *path, const char *value, int error)
{
    int fd = open(path, O_WRONLY);
    CHECK(fd >= 0);
    ssize_t rc = write(fd, value, strlen(value));
    CHECK(error ? (rc == -1 && errno == error) : rc == (ssize_t)strlen(value));
    CHECK(!close(fd));
}

static const char *read_text(const char *path)
{
    static char data[2048];
    int fd = open(path, O_RDONLY);
    CHECK(fd >= 0);
    int len = read(fd, data, sizeof(data)-1);
    CHECK(len > 0 && !close(fd));
    data[len] = 0;
    return data;
}

static unsigned long usage(const char *path)
{
    unsigned long total, user, system;
    CHECK(sscanf(read_text(path), "usage_usec %lu user_usec %lu system_usec %lu",
            &total, &user, &system) == 3);
    CHECK(total >= user + system && total <= user + system + 1);
    return total;
}

static void work(void)
{
    volatile unsigned long n = 0;
    for (unsigned i = 0; i < 2000000; i++)
        n += i;
}

static void verify_mask(int cpu)
{
    cpu_set_t mask;
    CPU_ZERO(&mask);
    CHECK(!sched_getaffinity(0, sizeof(mask), &mask));
    CHECK(CPU_COUNT(&mask) == 1 && CPU_ISSET(cpu, &mask));
}

static void check_clone_target(void)
{
    int dir = open(L, O_DIRECTORY | O_RDONLY);
    CHECK(dir >= 0);
    // Fixed-size Linux clone_args v2 layout, including the cgroup fd.
    uint64_t args[11] = {[0] = 1ULL << 33, [4] = SIGCHLD, [10] = dir};
    int status;
    pid_t child = syscall(SYS_clone3, args, sizeof(args));
    if (!child) {
        verify_mask(0);
        CHECK(strstr(read_text("/proc/self/cgroup"), "0::/parent/leaf\n"));
        _exit(0);
    }
    CHECK(child > 0 && waitpid(child, &status, 0) == child && status == 0);

    child = fork();
    if (!child) {
        CHECK(!setuid(65534));
        long rc = syscall(SYS_clone3, args, sizeof(args));
        if (!rc)
            _exit(1);
        CHECK(rc == -1 && errno == EACCES);
        _exit(0);
    }
    CHECK(child > 0 && waitpid(child, &status, 0) == child && status == 0);
    CHECK(!close(dir));
    puts("PASS clone3 target affinity and permission checks");
}

int main(void)
{
    CHECK(!mkdir(ROOT, 0755) && !mount("none", ROOT, "cgroup2", 0, NULL));
    CHECK(strstr(read_text("/proc/cgroups"), "cpuset\t0\t"));
    CHECK(!strcmp(read_text("/sys/devices/system/node/online"), "0\n"));
    CHECK(strstr(read_text(ROOT "/cgroup.controllers"), "cpuset"));
    CHECK(!mkdir(P, 0755));
    CHECK(access(P "/cpuset.cpus", F_OK) == -1 && errno == ENOENT);
    put(ROOT "/cgroup.subtree_control", "+cpuset +memory +pids", 0);
    put(P "/cgroup.subtree_control", "+cpuset", 0);
    CHECK(!mkdir(L, 0755));
    CHECK(!strcmp(read_text(L "/cpuset.cpus"), "\n"));
    put(P "/cpuset.mems", "0", 0);
    put(P "/cpuset.mems", "1", EINVAL);
    CHECK(!strcmp(read_text(L "/cpuset.mems.effective"), "0\n"));
    put(P "/cpuset.cpus", "0", 0);
    put(P "/cpuset.cpus", "1-0", EINVAL);
    put(P "/cpuset.cpus", "999999999", EINVAL);
    CHECK(!strcmp(read_text(L "/cpuset.cpus.effective"), "0\n"));
    check_clone_target();

    cpu_set_t original;
    CPU_ZERO(&original);
    CHECK(!sched_getaffinity(0, sizeof(original), &original));
    int count = CPU_COUNT(&original);
    CHECK(count > 0);
    CHECK(!sched_setaffinity(0, sizeof(original), &original));
    put(L "/cgroup.procs", "0", 0);
    verify_mask(0);
    cpu_set_t cpu1;
    CPU_ZERO(&cpu1);
    CPU_SET(1, &cpu1);
    CHECK(sched_setaffinity(0, sizeof(cpu1), &cpu1) == -1 && errno == EINVAL);
    if (count > 1) {
        put(P "/cpuset.cpus", "1", 0);
        verify_mask(1);
        put(P "/cpuset.cpus", "0", 0);
        verify_mask(0);
    }
    unsigned long before = usage(L "/cpu.stat");
    work();
    CHECK(usage(L "/cpu.stat") > before);
    put(ROOT "/cgroup.procs", "0", 0);
    cpu_set_t restored;
    CPU_ZERO(&restored);
    CHECK(!sched_getaffinity(0, sizeof(restored), &restored));
    CHECK(CPU_EQUAL(&original, &restored));
    printf("PASS cpuset inheritance, validation and affinity (%d CPUs)\n", count);
    before = usage(L "/cpu.stat");
    work();
    CHECK(usage(L "/cpu.stat") == before);
    pid_t child = fork();
    if (!child) {
        put(L "/cgroup.procs", "0", 0);
        verify_mask(0);
        work();
        _exit(0);
    }
    int status;
    CHECK(child > 0 && waitpid(child, &status, 0) == child && status == 0);
    unsigned long after = usage(L "/cpu.stat");
    CHECK(after > before && after == usage(P "/cpu.stat"));
    CHECK(access(P "/cpu.max", F_OK) < 0 && errno == ENOENT);
    put(ROOT "/cgroup.subtree_control", "+cpu", 0);
    CHECK(!strcmp(read_text(P "/cpu.max"), "max 100000\n"));
    put(P "/cpu.max", "2000 20000", 0);
    put(P "/cpu.max", "max 0", EINVAL);
    put(P "/cpu.max", "500 1000", EINVAL);
    CHECK(!strcmp(read_text(P "/cpu.max"), "2000 20000\n"));
    CHECK(access(L "/cpu.max", F_OK) < 0 && errno == ENOENT);
    child = fork();
    if (!child) {
        put(L "/cgroup.procs", "0", 0);
        for (int i = 0; i < 4; ++i) {
            work();
            CHECK(syscall(SYS_getpid) > 0);
        }
        _exit(0);
    }
    CHECK(child > 0 && waitpid(child, &status, 0) == child && status == 0);
    const char *stats = read_text(P "/cpu.stat");
    const char *throttle = strstr(stats, "nr_throttled ");
    unsigned long periods, usec;
    CHECK(throttle && sscanf(throttle, "nr_throttled %lu throttled_usec %lu",
            &periods, &usec) == 2 && periods && usec);
    printf("PASS parent CPU bandwidth applied to leaf (%lu throttles, %lu us)\n",
           periods, usec);
    put(P "/cpu.max", "max", 0);
    CHECK(!strcmp(read_text(P "/cpu.max"), "max 20000\n"));
    put(ROOT "/cgroup.subtree_control", "-cpu", 0);
    CHECK(access(P "/cpu.max", F_OK) < 0 && errno == ENOENT);
    after = usage(L "/cpu.stat");
    CHECK(!rmdir(L));
    CHECK(usage(P "/cpu.stat") == after);
    CHECK(!rmdir(P) && !umount(ROOT) && !rmdir(ROOT));
    puts("PASS hierarchical CPU time, migration, exit and removal");
    return 0;
}
