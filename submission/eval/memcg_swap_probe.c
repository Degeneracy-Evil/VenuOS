// Static musl probe. Run in the root of a fresh cgroup2 mount in a disposable
// guest with the memory controller available and the shell in the root group.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "FAIL line %d: %s (errno %d)\n", __LINE__, #expr, errno); \
    _exit(1); \
} } while (0)

static void put(const char *file, const char *text)
{
    int fd = open(file, O_WRONLY);
    CHECK(fd >= 0);
    CHECK(write(fd, text, strlen(text)) == (ssize_t)strlen(text));
    CHECK(close(fd) == 0);
}

static void expect_swap(unsigned long bytes)
{
    const char *files[] = {"parent/memory.swap.current", "parent/leaf/memory.swap.current"};
    for (int i = 0; i < 2; i++) {
        FILE *f = fopen(files[i], "r");
        unsigned long n;
        CHECK(f && fscanf(f, "%lu", &n) == 1);
        CHECK(fclose(f) == 0);
        if (n != bytes)
            fprintf(stderr, "%s has %lu, expected %lu\n", files[i], n, bytes);
        CHECK(n == bytes);
    }
}

int main(void)
{
    enum { P = 4096, LEN = 4 * P };
    char pid[32];
    snprintf(pid, sizeof(pid), "%d", getpid());
    put("cgroup.subtree_control", "+memory");
    CHECK(!mkdir("parent", 0755));
    put("parent/cgroup.subtree_control", "+memory");
    CHECK(!mkdir("parent/leaf", 0755));
    put("parent/memory.swap.max", "0");
    put("parent/leaf/cgroup.procs", pid);
    unsigned char *p = mmap(NULL, LEN, PROT_READ | PROT_WRITE,
                            MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(p != MAP_FAILED);
    for (int i = 0; i < 4; i++)
        memset(p + P * i, i + 1, P);
    // Reclaim from outside the original group must honor the frame owner.
    put("cgroup.procs", pid);
    CHECK(!madvise(p, LEN, MADV_PAGEOUT));
    expect_swap(0);
    put("parent/memory.swap.max", "8192");
    CHECK(!madvise(p, LEN, MADV_PAGEOUT));
    expect_swap(2 * P);
    put("parent/memory.swap.max", "0");
    expect_swap(2 * P);

    pid_t child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        for (int i = 0; i < 4; i++)
            CHECK(p[P * i] == i + 1);
        _exit(0);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && status == 0);
    expect_swap(2 * P);
    for (int i = 0; i < 4; i++)
        CHECK(p[P * i] == i + 1);
    expect_swap(0);
    CHECK(!munmap(p, LEN));

    put("parent/memory.swap.max", "max");
    put("parent/leaf/memory.swap.max", "4096");
    put("parent/leaf/cgroup.procs", pid);
    p = mmap(NULL, LEN, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(p != MAP_FAILED);
    memset(p, 42, LEN);
    CHECK(!madvise(p, LEN, MADV_PAGEOUT));
    expect_swap(P);
    CHECK(!munmap(p, LEN));
    expect_swap(0);
    put("cgroup.procs", pid);
    CHECK(!rmdir("parent/leaf") && !rmdir("parent"));
    put("cgroup.subtree_control", "-memory");
    puts("PASS memcg_swap");
    return 0;
}
