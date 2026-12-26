// Build with a static musl compiler. Run in a disposable guest with CAP_IPC_LOCK.
#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do {                                                      \
    if (!(expr)) {                                                            \
        fprintf(stderr, "FAIL line %d: %s (errno %d)\n", __LINE__, #expr, errno); \
        _exit(1);                                                             \
    }                                                                         \
} while (0)

enum { P = 4096, H = 512 * P, LEN = 6 * H + 3 * P };
static unsigned char residency[LEN / P];

static void check_mapping(int extra, int hint)
{
    const int rw = PROT_READ | PROT_WRITE;
    // A hint tests a partial first PMD on kernels that honor it.
    void *addr = hint ? (void *)(uintptr_t)0x28001000 : NULL;
    unsigned char *p = mmap(addr, LEN, rw, MAP_PRIVATE | MAP_ANONYMOUS | extra, -1, 0);
    CHECK(p != MAP_FAILED);
    CHECK(mincore(p, LEN, residency) == 0);
    for (int i = 0; i < LEN / P; ++i) {
        CHECK(residency[i] & 1);
        CHECK(p[i * P] == 0);
        p[i * P] = (unsigned char)(i + 1);
    }

    size_t middle = H - ((uintptr_t)p & (H - 1)) + 7 * P;
    CHECK(mprotect(p + middle, P, PROT_READ) == 0);
    CHECK(mprotect(p + middle, P, rw) == 0);
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (pid == 0) {
        p[middle] ^= 1;
        p[middle + 2 * H] ^= 1;
        p[LEN - P] ^= 1;
        CHECK(munmap(p + middle + H, P) == 0);
        _exit(0);
    }
    int status;
    CHECK(waitpid(pid, &status, 0) == pid && status == 0);
    for (int i = 0; i < LEN / P; ++i)
        CHECK(p[i * P] == (unsigned char)(i + 1));

    CHECK(munmap(p + middle + H, P) == 0);
    CHECK(mincore(p + middle + H, P, residency) == -1 && errno == ENOMEM);
    CHECK(munmap(p, LEN) == 0);
}

int main(void)
{
    for (unsigned long disabled = 0; disabled <= 1; ++disabled) {
        CHECK(prctl(PR_SET_THP_DISABLE, disabled, 0L, 0L, 0L) == 0);
        CHECK(prctl(PR_GET_THP_DISABLE, 0L, 0L, 0L, 0L) == (int)disabled);
        check_mapping(MAP_POPULATE, 1);
        check_mapping(MAP_LOCKED, 0);
        CHECK(mlockall(MCL_FUTURE) == 0);
        check_mapping(0, 1);
        CHECK(munlockall() == 0);
    }
    puts("PASS populate_thp");
    return 0;
}
