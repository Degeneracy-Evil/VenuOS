// Static musl probe for disposable 512 MiB / 1 GiB guests without swap.
// Run after futex_cmp_requeue01 as well as on a fresh boot. Pass 1 to disable THP.
#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <unistd.h>

#define CHECK(expr) do {                                                      \
    if (!(expr)) {                                                            \
        fprintf(stderr, "FAIL line %d: %s (errno %d)\n", __LINE__, #expr, errno); \
        _exit(1);                                                             \
    }                                                                         \
} while (0)

enum { P = 4096, MiB = 1024 * 1024, RW = PROT_READ | PROT_WRITE,
       ANON = MAP_PRIVATE | MAP_ANONYMOUS, POP = ANON | MAP_POPULATE };

int main(int argc, char **argv)
{
    unsigned long disabled = argc > 1 && atoi(argv[1]) != 0;
    CHECK(prctl(PR_SET_THP_DISABLE, disabled, 0L, 0L, 0L) == 0);
    unsigned char *guard = mmap(NULL, P, RW, POP, -1, 0);
    CHECK(guard != MAP_FAILED);
    *guard = 0xa5;

    for (int round = 0; round < 2; ++round) {
        // Above the signal trampoline, with an unaligned PMD prefix.
        void *hint = (void *)(uintptr_t)0x80001000;
        unsigned char present;
        errno = 0;
        void *p = mmap(hint, 1152 * MiB, RW, POP, -1, 0);
        CHECK(p == MAP_FAILED && errno == ENOMEM);
        CHECK(mincore(hint, P, &present) == -1 && errno == ENOMEM);
        CHECK(mprotect(guard, P, PROT_READ) == 0);
        CHECK(*guard == 0xa5);
        CHECK(mprotect(guard, P, RW) == 0);
        for (int pop = 0; pop <= 1; ++pop) {
            unsigned char *q = mmap(NULL, P, RW, pop ? POP : ANON, -1, 0);
            CHECK(q != MAP_FAILED && !*q);
            *q = 0x5a;
            CHECK(munmap(q, P) == 0);
        }
        // Reuse the hint and verify that a useful amount of RAM is available.
        unsigned char *retry = mmap(hint, 32 * MiB, RW, POP, -1, 0);
        CHECK(retry == hint);
        for (size_t i = 0; i < 32 * MiB; i += P) {
            CHECK(!retry[i]);
            retry[i] = 0x5a;
        }
        CHECK(munmap(retry, 32 * MiB) == 0);
        printf("PASS rollback round=%d thp_disabled=%lu\n", round, disabled);
        fflush(stdout);
    }
    CHECK(munmap(guard, P) == 0);
    return 0;
}
