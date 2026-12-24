// Build with target musl-gcc -static -O2. Run as root in a disposable guest.
#define _GNU_SOURCE
#include <errno.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <sys/sem.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    dprintf(2, "FAIL line %d %s errno=%d\n", __LINE__, #expr, errno); \
    _exit(1); } } while (0)

static void reap(pid_t pid)
{
    int status;
    CHECK(pid > 0 && waitpid(pid, &status, 0) == pid);
    CHECK(WIFEXITED(status) && !WEXITSTATUS(status));
}

int main(void)
{
    int id = semget(IPC_PRIVATE, 2, 0600);
    CHECK(id >= 0);
    struct sembuf batch[] = {{0, 3, SEM_UNDO}, {0, -1, SEM_UNDO}, {1, -1, IPC_NOWAIT}};
    CHECK(semop(id, batch, 3) == -1 && errno == EAGAIN);
    CHECK(semctl(id, 0, GETVAL) == 0);
    pid_t child = fork();
    if (!child) {
        CHECK(!semop(id, batch, 2));
        CHECK(semctl(id, 0, GETVAL) == 2);
        _exit(0);
    }
    reap(child);
    CHECK(semctl(id, 0, GETVAL) == 0);
    child = syscall(SYS_clone, CLONE_SYSVSEM | SIGCHLD, NULL, NULL, NULL, 0);
    if (!child) {
        CHECK(!semop(id, batch, 2));
        _exit(0);
    }
    reap(child);
    CHECK(semctl(id, 0, GETVAL) == 2);
    CHECK(!unshare(CLONE_SYSVSEM));
    CHECK(semctl(id, 0, GETVAL) == 0);

    CHECK(!semop(id, batch, 2));
    CHECK(!semctl(id, 0, SETVAL, 4));
    CHECK(!unshare(CLONE_SYSVSEM));
    CHECK(semctl(id, 0, GETVAL) == 4);
    child = fork();
    if (!child) {
        CHECK(!unshare(CLONE_NEWIPC));
        CHECK(semctl(id, 0, GETVAL) == -1 && errno == EINVAL);
        _exit(0);
    }
    reap(child);
    struct timespec timeout = {.tv_nsec = 10000000};
    struct sembuf wait = {1, -1, 0};
    CHECK(syscall(SYS_semtimedop, id, &wait, 1, &timeout) == -1 && errno == EAGAIN);
    child = fork();
    if (!child) {
        CHECK(semop(id, &wait, 1) == -1 && errno == EIDRM);
        _exit(0);
    }
    for (int i = 0; i < 1000 && !semctl(id, 1, GETNCNT); i++)
        usleep(1000);
    CHECK(semctl(id, 1, GETNCNT) == 1);
    CHECK(!semctl(id, 0, IPC_RMID));
    reap(child);
    puts("PASS semop rollback, SEM_UNDO, shared undo, SETVAL, IPC isolation, timeout and removal");
    return 0;
}
