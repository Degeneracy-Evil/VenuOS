// Build with a target musl-gcc -static -O2. Run as root in a disposable guest.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    dprintf(2, "FAIL line %d %s errno=%d\n", __LINE__, #expr, errno); \
    _exit(1); } } while (0)

#define CG "/tmp/cgmem"
#define P CG "/parent"
#define A P "/a"
#define B P "/b"
#define LIMIT CG "/limit"
#define LEAF LIMIT "/leaf"
#define PAGE 4096
#define N 32

static void put(const char *path, const char *text)
{
    int fd = open(path, O_WRONLY);
    CHECK(fd >= 0);
    CHECK(write(fd, text, strlen(text)) == (ssize_t)strlen(text));
    CHECK(!close(fd));
}

static long value(const char *path, const char *key)
{
    char data[1024] = {0};
    int fd = open(path, O_RDONLY);
    CHECK(fd >= 0);
    CHECK(read(fd, data, sizeof(data)-1) > 0);
    CHECK(!close(fd));
    char *start = strstr(data, key);
    CHECK(start != NULL);
    return strtol(start + strlen(key), NULL, 10);
}

#define CURRENT(dir) value(dir "/memory.current", "")
#define STAT(dir, key) value(dir "/memory.stat", key " ")
#define EVENT(dir, key) value(dir "/memory.events", key " ")

static void check_anon(void)
{
    put(A "/cgroup.procs", "0");
    volatile char *mem = mmap(NULL, PAGE*N, PROT_READ | PROT_WRITE,
            MAP_ANONYMOUS | MAP_PRIVATE | MAP_NORESERVE, -1, 0);
    CHECK(mem != MAP_FAILED);
    long before = STAT(A, "anon");
    for (int i = 0; i < N; ++i)
        mem[PAGE*i] = 1;
    long after = STAT(A, "anon");
    CHECK(after == before + PAGE*N);
    CHECK(CURRENT(P) == CURRENT(A));
    put(B "/cgroup.procs", "0");
    CHECK(STAT(A, "anon") == after);

    pid_t child = fork();
    if (!child) {
        long original = STAT(B, "anon");
        for (int i = 0; i < N; ++i) {
            CHECK(mem[PAGE*i] == 1);
            mem[PAGE*i] = 2;
        }
        CHECK(STAT(B, "anon") == original + PAGE*N);
        CHECK(STAT(A, "anon") == after);
        _exit(0);
    }
    int status;
    CHECK(child > 0 && waitpid(child, &status, 0) == child && status == 0);
    CHECK(value(B "/memory.peak", "") >= PAGE*N);
    CHECK(mem[0] == 1 && !munmap((void *)mem, PAGE*N));
    CHECK(STAT(A, "anon") == before);
    put(CG "/cgroup.procs", "0");
    puts("PASS anon, migration, COW, peak and release");
}

static void check_file(void)
{
    int fd = open("/glibc/cg-data", O_CREAT | O_EXCL | O_RDWR, 0600);
    CHECK(fd >= 0);
    char page[PAGE] = {1};
    put(A "/cgroup.procs", "0");
    long before = STAT(A, "file");
    CHECK(write(fd, page, PAGE) == PAGE);
    CHECK(STAT(A, "file") == before + PAGE);
    put(B "/cgroup.procs", "0");
    long other = STAT(B, "file");
    volatile char *mem = mmap(NULL, PAGE, PROT_READ, MAP_PRIVATE, fd, 0);
    CHECK(mem != MAP_FAILED && mem[0] == 1);
    CHECK(STAT(B, "file") == other);
    CHECK(!munmap((void *)mem, PAGE));
    CHECK(!ftruncate(fd, 0));
    CHECK(STAT(A, "file") == before);
    CHECK(!close(fd) && !unlink("/glibc/cg-data"));
    put(CG "/cgroup.procs", "0");
    puts("PASS shared file charge and truncation");
}

static int anonymous_pressure(void)
{
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        volatile char *p = mmap(NULL, 3<<20, PROT_READ | PROT_WRITE,
                                MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        CHECK(p != MAP_FAILED);
        put(B "/cgroup.procs", "0");
        for (int i = 0; i < (3<<20); i += PAGE)
            p[i] = 1;
        _exit(0);
    }
    int status;
    CHECK(waitpid(pid, &status, 0) == pid);
    return status;
}

static void check_protection(void)
{
    int fd = open("/glibc/cg-evict", O_CREAT | O_EXCL | O_RDWR, 0600);
    CHECK(fd >= 0);
    char page[PAGE] = {7};
    put(A "/cgroup.procs", "0");
    for (int i = 0; i < 512; i++)
        CHECK(write(fd, page, sizeof page) == PAGE);
    put(CG "/cgroup.procs", "0");
    CHECK(!fsync(fd) && STAT(A, "file") >= (2<<20));
    put(P "/memory.swap.max", "0");
    CHECK(value(P "/memory.swap.max", "") == 0 && value(P "/memory.swap.current", "") == 0);
    put(P "/memory.max", "4M");
    put(A "/memory.min", "2M");
    int status = anonymous_pressure();
    CHECK(WIFSIGNALED(status) && WTERMSIG(status) == SIGKILL);
    CHECK(STAT(A, "file") >= (2<<20) && EVENT(P, "oom_kill") >= 1);
    put(A "/memory.min", "0");
    put(A "/memory.low", "2M");
    CHECK(anonymous_pressure() == 0);
    CHECK(STAT(A, "file") < (2<<20) && EVENT(A, "low") > 0);
    put(A "/memory.low", "0");
    put(P "/memory.max", "max");
    CHECK(pread(fd, page, PAGE, 0) == PAGE && page[0] == 7);
    CHECK(!ftruncate(fd, 0) && !close(fd) && !unlink("/glibc/cg-evict"));
    puts("PASS memory.min protects clean pages, memory.low yields under pressure");
}

static void check_shmem(void)
{
    put(A "/cgroup.procs", "0");
    long before = STAT(A, "shmem");
    long file = STAT(A, "file");
    volatile char *mem = mmap(NULL, PAGE*N, PROT_READ | PROT_WRITE,
            MAP_ANONYMOUS | MAP_SHARED | MAP_NORESERVE, -1, 0);
    CHECK(mem != MAP_FAILED);
    for (int i = 0; i < N; ++i)
        mem[PAGE*i] = 1;
    CHECK(STAT(A, "shmem") == before + PAGE*N);
    CHECK(STAT(A, "file") == file + PAGE*N);
    put(CG "/cgroup.procs", "0");
    CHECK(!munmap((void *)mem, PAGE*N));
    CHECK(STAT(A, "shmem") == before && STAT(A, "file") == file);
    puts("PASS shared anonymous pages and release");
}

static void check_last_page(void)
{
    int fd = open("/glibc/cg-hole", O_CREAT | O_EXCL | O_RDWR, 0600);
    CHECK(fd >= 0 && !ftruncate(fd, PAGE*N));
    put(LIMIT "/memory.max", "4K");
    put(LEAF "/cgroup.procs", "0");
    char byte = 1;
    CHECK(read(fd, &byte, 1) == 1 && byte == 0);
    CHECK(STAT(LEAF, "file") == PAGE && EVENT(LIMIT, "max") == 0);
    CHECK(read(fd, &byte, 1) == 1);
    // A different page can replace a clean, unprotected one at the limit.
    CHECK(pread(fd, &byte, 1, 2*PAGE) == 1 && byte == 0);
    CHECK(CURRENT(LEAF) == PAGE);
    put(LEAF "/memory.min", "4K");
    CHECK(pread(fd, &byte, 1, PAGE) == -1 && errno == ENOMEM);
    CHECK(CURRENT(LEAF) == PAGE && EVENT(LIMIT, "max") > 0);
    CHECK(EVENT(LIMIT, "oom_kill") == 0);
    put(LIMIT "/memory.max", "8K");
    CHECK(pread(fd, &byte, 1, PAGE) == 1 && byte == 0);
    CHECK(STAT(LEAF, "file") == 2*PAGE);
    put(CG "/cgroup.procs", "0");
    CHECK(!ftruncate(fd, 0) && !close(fd) && !unlink("/glibc/cg-hole"));
    CHECK(CURRENT(LIMIT) == 0);
    puts("PASS demand I/O, nonfatal ENOMEM and retry after raising limit");
}

static void check_limit(void)
{
    CHECK(CURRENT(LIMIT) == 0);
    long denied = EVENT(LIMIT, "max");
    put(LIMIT "/memory.max", "32K");
    pid_t child = fork();
    if (!child) {
        volatile char *mem = mmap(NULL, PAGE*N, PROT_READ | PROT_WRITE,
                MAP_ANONYMOUS | MAP_PRIVATE | MAP_NORESERVE, -1, 0);
        CHECK(mem != MAP_FAILED);
        put(LEAF "/cgroup.procs", "0");
        for (int i = 0; i < N; ++i)
            mem[PAGE*i] = 3;
        _exit(1);
    }
    int status;
    CHECK(child > 0 && waitpid(child, &status, 0) == child);
    CHECK(WIFSIGNALED(status) && WTERMSIG(status) == SIGKILL);
    CHECK(EVENT(LIMIT, "max") > denied && EVENT(LIMIT, "oom_kill") == 1);
    // waitpid can complete before the deferred address space teardown.
    for (int i = 0; i < 100 && CURRENT(LIMIT); ++i)
        usleep(10000);
    CHECK(CURRENT(LIMIT) == 0 && CURRENT(LEAF) == 0);
    put(LIMIT "/memory.max", "max");
    puts("PASS ancestor limit, OOM signal and rollback");
}

static void check_domain(void)
{
    int fd = open(P "/cgroup.procs", O_WRONLY);
    CHECK(fd >= 0 && write(fd, "0", 1) == -1 && errno == EBUSY);
    CHECK(!close(fd));
    put(A "/cgroup.procs", "0");
    fd = open(A "/cgroup.subtree_control", O_WRONLY);
    CHECK(fd >= 0 && write(fd, "+memory", 7) == -1 && errno == EBUSY);
    CHECK(!close(fd));
    put(A "/pids.max", "1");
    CHECK(fork() == -1 && errno == EAGAIN);
    put(P "/cgroup.subtree_control", "-pids");
    pid_t child = fork();
    if (!child)
        _exit(0);
    int status;
    CHECK(child > 0 && waitpid(child, &status, 0) == child && status == 0);
    put(CG "/cgroup.procs", "0");
    put(P "/cgroup.subtree_control", "+pids");
    CHECK(value(A "/pids.current", "") == 0);
    fd = open(A "/cgroup.procs", O_WRONLY);
    CHECK(fd >= 0 && !rmdir(A) && !mkdir(A, 0755));
    CHECK(write(fd, "0", 1) == -1 && (errno == ENOENT || errno == ENODEV));
    CHECK(!close(fd) && value(A "/pids.current", "") == 0);
    puts("PASS domain rules, disabled pids limit and stale descriptor");
}

int main(void)
{
    CHECK(!mkdir(CG, 0755));
    CHECK(!mount("none", CG, "cgroup2", 0, NULL));
    put(CG "/cgroup.subtree_control", "+memory +pids");
    CHECK(!mkdir(P, 0755));
    put(P "/cgroup.subtree_control", "+pids +memory");
    CHECK(!mkdir(A, 0755) && !mkdir(B, 0755));
    CHECK(CURRENT(P) == 0);
    put(P "/memory.max", "65537");
    CHECK(value(P "/memory.max", "") == 69632);
    put(P "/memory.max", "max");
    check_anon();
    check_file();
    check_shmem();
    check_protection();
    CHECK(!mkdir(LIMIT, 0755));
    put(LIMIT "/cgroup.subtree_control", "+memory");
    CHECK(!mkdir(LEAF, 0755));
    check_last_page();
    check_limit();
    CHECK(!rmdir(LEAF) && !rmdir(LIMIT));
    check_domain();
    CHECK(!rmdir(A) && !rmdir(B) && !rmdir(P));
    CHECK(!umount(CG) && !rmdir(CG));
    return 0;
}
