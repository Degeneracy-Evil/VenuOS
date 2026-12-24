// Run on a writable, disk-backed filesystem. Durations are guest nanoseconds.
// Time only the first touch of each new mapping, after warming the file cache.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) { \
    dprintf(2, "FAIL line %d %s errno=%d\n", __LINE__, #x, errno); _exit(1); \
} } while (0)

enum { PAGE = 4096, N = 384, SIZE = N * PAGE, REPS = 6 };
static long now(void) {
    struct timespec t;
    CHECK(!clock_gettime(CLOCK_MONOTONIC, &t));
    return t.tv_sec * 1000000000L + t.tv_nsec;
}

static void touch(const char *name, int fd, int prot, int stride) {
    long elapsed = 0;
    for (int r = 0; r <= REPS; ++r) {
        int flags = MAP_PRIVATE | (fd < 0 ? MAP_ANONYMOUS : 0);
        volatile unsigned char *p = mmap(NULL, SIZE, prot, flags, fd, 0);
        CHECK(p != MAP_FAILED);
        long start = now();
        for (int i = 0; i < N; i += stride) {
            if (prot & PROT_WRITE) {
                p[i * PAGE] = 123;
                CHECK(p[i * PAGE] == 123);
            } else {
                CHECK(p[i * PAGE] == (fd < 0 ? 0 : i % 251));
            }
        }
        long dt = now() - start;
        if (r) elapsed += dt;
        CHECK(!munmap((void *)p, SIZE));
    }
    printf("BENCH %s %ld ns per %d touches\n", name, elapsed / REPS, N / stride);
}

int main(void) {
    char path[] = "./fault-cost-XXXXXX";
    CHECK(sysconf(_SC_PAGESIZE) == PAGE);
    setbuf(stdout, NULL);
    int fd = mkstemp(path);
    CHECK(fd >= 0);
    unsigned char page[PAGE] = {0};
    for (int i = 0; i < N; ++i) {
        page[0] = i % 251;
        CHECK(write(fd, page, PAGE) == PAGE);
    }
    CHECK(!fsync(fd));
    touch("anon_zero", -1, PROT_READ, 1);
    touch("anon_write", -1, PROT_READ | PROT_WRITE, 1);
    touch("file_dense", fd, PROT_READ, 1);
    touch("file_sparse", fd, PROT_READ, 16);
    touch("text_dense", fd, PROT_READ | PROT_EXEC, 1);
    touch("text_sparse", fd, PROT_READ | PROT_EXEC, 16);
    touch("file_private_write", fd, PROT_READ | PROT_WRITE, 1);
    CHECK(pread(fd, page, PAGE, 0) == PAGE && !page[0]);
    CHECK(!unlink(path));
    // The child inherits sparse entries and close-on-exec flags but never
    // changes the caller's descriptor table when replacing or closing them.
    CHECK(dup3(fd, 1023, O_CLOEXEC) == 1023);
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        CHECK(fcntl(1023, F_GETFD) == FD_CLOEXEC);
        CHECK(!close(fd) && !close(1023));
        CHECK(fcntl(1023, F_GETFD) < 0 && errno == EBADF);
        _exit(0);
    }
    int status;
    CHECK(waitpid(pid, &status, 0) == pid && status == 0);
    CHECK(fcntl(1023, F_GETFD) == FD_CLOEXEC);
    CHECK(!close(1023) && !close(fd));
    puts("PASS mapping and fd checks");
    return 0;
}
