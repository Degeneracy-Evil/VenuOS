#define _GNU_SOURCE
#include <assert.h>
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <unistd.h>

int main(void)
{
    const int rt = SIGRTMIN + 2;
    sigset_t set;
    sigemptyset(&set);
    sigaddset(&set, rt);
    assert(!sigprocmask(SIG_BLOCK, &set, NULL));
    struct rlimit lim = {2, 2};
    assert(!setrlimit(RLIMIT_SIGPENDING, &lim));
    int pid = getpid(), tid = syscall(SYS_gettid);
    assert(!syscall(SYS_tgkill, pid, tid, rt));
    assert(!sigqueue(pid, rt, (union sigval){.sival_int = 7}));
    assert(syscall(SYS_tgkill, pid, tid, rt) == -1 && errno == EAGAIN);
    assert(sigqueue(pid, rt, (union sigval){0}) == -1 && errno == EAGAIN);
    siginfo_t info;
    assert(sigwaitinfo(&set, &info) == rt);
    assert(!sigqueue(pid, rt, (union sigval){.sival_int = 8}));
    assert(sigwaitinfo(&set, &info) == rt && info.si_value.sival_int == 7);
    assert(sigwaitinfo(&set, &info) == rt && info.si_value.sival_int == 8);
    puts("PASS shared realtime signal quota, EAGAIN, dequeue refund and FIFO");
}
