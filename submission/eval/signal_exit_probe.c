// Build with the guest musl-gcc -static -pthread -O2. Run under a timeout.
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/signalfd.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) { \
    dprintf(2, "FAIL line %d: %s (errno %d)\n", __LINE__, #test, errno); \
    _exit(101); \
} } while (0)

enum { WORKERS = 6 };
static int ready[2];

static void *worker(void *unused)
{
    (void)unused;
    CHECK(write(ready[1], "w", 1) == 1);
    for (;;)
        pause();
}

static void receive(int fd, int signo)
{
    struct pollfd p = { .fd = fd, .events = POLLIN };
    CHECK(poll(&p, 1, 2000) == 1 && (p.revents & POLLIN));
    struct signalfd_siginfo si;
    CHECK(read(fd, &si, sizeof(si)) == sizeof(si));
    CHECK(si.ssi_signo == (unsigned)signo);
    CHECK(si.ssi_pid == (unsigned)getppid());
}

static void child(int group_exit)
{
    close(ready[0]);
    sigset_t mask;
    sigemptyset(&mask);
    sigaddset(&mask, SIGUSR1);
    sigaddset(&mask, SIGUSR2);
    CHECK(pthread_sigmask(SIG_BLOCK, &mask, NULL) == 0);
    for (int i = 0; i < WORKERS; ++i) {
        pthread_t t;
        CHECK(pthread_create(&t, NULL, worker, NULL) == 0);
    }
    sigdelset(&mask, SIGUSR2);
    sigaddset(&mask, SIGKILL);
    sigaddset(&mask, SIGSTOP);
    int fd = signalfd(-1, &mask, SFD_NONBLOCK);
    CHECK(fd >= 0);
    CHECK(write(ready[1], "r", 1) == 1);
    receive(fd, SIGUSR1);
    sigdelset(&mask, SIGUSR1);
    sigaddset(&mask, SIGUSR2);
    CHECK(signalfd(fd, &mask, 0) == fd);
    CHECK(write(ready[1], "u", 1) == 1);
    receive(fd, SIGUSR2);
    if (group_exit)
        _exit(37);
    CHECK(write(ready[1], "k", 1) == 1);
    for (;;)
        pause();
}

int main(void)
{
    for (int i = 0; i < 16; ++i) {
        CHECK(pipe(ready) == 0);
        pid_t pid = fork();
        CHECK(pid >= 0);
        if (!pid)
            child(i % 2);
        close(ready[1]);
        char c;
        for (int j = 0; j <= WORKERS; ++j)
            CHECK(read(ready[0], &c, 1) == 1 && (c == 'w' || c == 'r'));
        CHECK(kill(pid, SIGUSR1) == 0);
        CHECK(read(ready[0], &c, 1) == 1 && c == 'u');
        CHECK(kill(pid, SIGUSR2) == 0);
        int status;
        if (!(i % 2)) {
            CHECK(read(ready[0], &c, 1) == 1 && c == 'k');
            CHECK(kill(pid, SIGSTOP) == 0);
            CHECK(waitpid(pid, &status, WUNTRACED) == pid);
            CHECK(WIFSTOPPED(status) && WSTOPSIG(status) == SIGSTOP);
            CHECK(kill(pid, SIGKILL) == 0);
        }
        CHECK(waitpid(pid, &status, 0) == pid);
        if (i % 2)
            CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 37);
        else
            CHECK(WIFSIGNALED(status) && WTERMSIG(status) == SIGKILL);
        close(ready[0]);
    }
    puts("PASS signal_exit");
    return 0;
}
