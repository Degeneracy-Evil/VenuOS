// Build with target musl-gcc -static -O2. Run in a disposable guest.
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    dprintf(2, "FAIL line %d %s errno=%d\n", __LINE__, #expr, errno); \
    _exit(1); } } while (0)

static volatile sig_atomic_t expired;

static void on_alarm(int sig)
{
    expired = sig == SIGALRM;
}

static long long nanos(clockid_t clock)
{
    struct timespec now;
    CHECK(!clock_gettime(clock, &now));
    return now.tv_sec * 1000000000LL + now.tv_nsec;
}

static void check_timer(clockid_t clock, int absolute)
{
    int id;
    expired = 0;
    CHECK(!syscall(SYS_timer_create, clock, NULL, &id));
    CHECK(syscall(SYS_timer_getoverrun, id) == 0);
    long long start = nanos(clock);
    long long target = 50000000 + (absolute ? start : 0);
    struct itimerspec setting = {.it_value = {target / 1000000000, target % 1000000000}};
    CHECK(!syscall(SYS_timer_settime, id, absolute ? TIMER_ABSTIME : 0, &setting, NULL));
    CHECK(!usleep(100000));
    CHECK(!expired);
    CHECK(!syscall(SYS_timer_gettime, id, &setting));
    CHECK(setting.it_value.tv_sec == 0 && setting.it_value.tv_nsec > 0);
    long long stop = nanos(CLOCK_MONOTONIC) + 2000000000;
    while (!expired && nanos(CLOCK_MONOTONIC) < stop) {
        for (volatile int i = 0; i < 10000; i++) {}
    }
    CHECK(expired && nanos(clock) - start >= 49000000);
    CHECK(!syscall(SYS_timer_gettime, id, &setting));
    CHECK(!setting.it_value.tv_sec && !setting.it_value.tv_nsec);
    CHECK(!syscall(SYS_timer_delete, id));
    CHECK(syscall(SYS_timer_getoverrun, id) == -1 && errno == EINVAL);
    printf("PASS cpu timer clock=%d absolute=%d\n", clock, absolute);
}

int main(void)
{
    CHECK(signal(SIGALRM, on_alarm) != SIG_ERR);
    check_timer(CLOCK_PROCESS_CPUTIME_ID, 0);
    check_timer(CLOCK_THREAD_CPUTIME_ID, 1);
    return 0;
}
