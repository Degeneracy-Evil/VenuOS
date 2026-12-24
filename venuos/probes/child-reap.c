#define _GNU_SOURCE
#include <assert.h>
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>

static volatile sig_atomic_t noticed;
static void handler(int sig) { noticed += sig == SIGCHLD; }

static void test(void (*fn)(int), int flags, int waitable, int notifications)
{
    struct sigaction sa = {.sa_handler = fn, .sa_flags = flags};
    sigemptyset(&sa.sa_mask);
    assert(!sigaction(SIGCHLD, &sa, NULL));
    noticed = 0;
    pid_t pid = fork();
    assert(pid >= 0);
    if (!pid) _exit(17);
    int status;
    pid_t ret;
    do ret = waitpid(pid, &status, 0); while (ret < 0 && errno == EINTR);
    if (waitable)
        assert(ret == pid && WIFEXITED(status) && WEXITSTATUS(status) == 17);
    else
        assert(ret < 0 && errno == ECHILD);
    assert(noticed == notifications);
    assert(kill(pid, 0) < 0 && errno == ESRCH);
}

int main(void)
{
    struct rusage before, after;
    assert(!getrusage(RUSAGE_CHILDREN, &before));
    test(SIG_IGN, 0, 0, 0);
    test(SIG_DFL, SA_NOCLDWAIT, 0, 0);
    test(handler, SA_NOCLDWAIT, 0, 1);
    assert(!getrusage(RUSAGE_CHILDREN, &after));
    assert(before.ru_minflt == after.ru_minflt);
    test(SIG_DFL, 0, 1, 0);
    test(handler, 0, 1, 1);
    puts("PASS SIGCHLD disposition, SA_NOCLDWAIT, ECHILD and accounting");
}
