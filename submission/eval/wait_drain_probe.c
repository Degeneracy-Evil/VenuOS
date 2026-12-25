// Build with -static -pthread and run in a disposable guest with room for 800 children.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do {                                                      \
    if (!(expr)) {                                                            \
        fprintf(stderr, "FAIL line %d: %s (errno %d)\n", __LINE__, #expr, errno); \
        exit(1);                                                              \
    }                                                                         \
} while (0)

static pid_t pids[800];
static atomic_int seen[800];
static atomic_int total;
static int count;

static double now(void)
{
    struct timespec ts;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &ts) == 0);
    return ts.tv_sec + ts.tv_nsec / 1e9;
}

// A live child at the tail must not hide a waitable sibling.
static void check_siblings(void)
{
    int status;
    siginfo_t info = {0};
    pid_t first = fork();
    CHECK(first >= 0);
    if (!first)
        _exit(31);
    CHECK(waitid(P_PID, first, &info, WEXITED | WNOWAIT) == 0);
    CHECK(info.si_pid == first && info.si_status == 31);
    pid_t second = fork();
    CHECK(second >= 0);
    if (!second) {
        sleep(5);
        _exit(1);
    }
    CHECK(waitpid(-1, &status, WNOHANG) == first);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 31);
    CHECK(waitpid(-1, &status, WNOHANG) == 0);
    CHECK(kill(second, SIGKILL) == 0);
    CHECK(waitpid(second, &status, 0) == second);
    CHECK(WIFSIGNALED(status) && WTERMSIG(status) == SIGKILL);
}

static void *drain(void *unused)
{
    (void)unused;
    for (;;) {
        int status;
        pid_t pid = waitpid(-1, &status, 0);
        if (pid < 0) {
            if (errno == EINTR)
                continue;
            CHECK(errno == ECHILD);
            return NULL;
        }
        int i = 0;
        while (i < count && pids[i] != pid)
            i++;
        CHECK(i < count && WIFEXITED(status) && WEXITSTATUS(status) == i % 100);
        CHECK(!atomic_exchange(&seen[i], 1));
        atomic_fetch_add(&total, 1);
    }
}

static void run(int n, int concurrent)
{
    count = n;
    total = 0;
    for (int i = 0; i < count; i++) {
        pid_t pid = fork();
        CHECK(pid >= 0);
        if (!pid)
            _exit(i % 100);
        pids[i] = pid;
        seen[i] = 0;
    }
    // Wait until all statuses are available, without consuming them.
    for (int i = 0; i < count; i++) {
        siginfo_t info = {0};
        CHECK(waitid(P_PID, pids[i], &info, WEXITED | WNOWAIT) == 0);
        CHECK(info.si_pid == pids[i] && info.si_status == i % 100);
    }
    // A failed status write must leave every child waitable.
    CHECK(syscall(SYS_wait4, -1L, (void *)-1, 0L, NULL) == -1 && errno == EFAULT);
    pthread_t peer;
    double start = now();
    if (concurrent)
        CHECK(pthread_create(&peer, NULL, drain, NULL) == 0);
    drain(NULL);
    if (concurrent)
        CHECK(pthread_join(peer, NULL) == 0);
    CHECK(total == count);
    printf("WAITED %d threads=%d seconds=%.6f\n", count, 1 + concurrent, now() - start);
    fflush(stdout);
}

int main(void)
{
    check_siblings();
    run(64, 0);
    run(256, 0);
    run(800, 0);
    run(256, 1);
    return 0;
}
