#define _GNU_SOURCE
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/msg.h>
#include <sys/sem.h>
#include <sys/shm.h>
#include <sys/wait.h>
#include <unistd.h>

#ifndef MSG_COPY
#define MSG_COPY 040000
#endif

static void request_id(const char *path, int id)
{
    int fd = open(path, O_WRONLY);
    char buf[32];
    int n = snprintf(buf, sizeof(buf), "%d\n", id);
    assert(fd >= 0 && write(fd, buf, n) == n);
    close(fd);
}

static void reap(pid_t pid)
{
    int status;
    assert(pid > 0 && waitpid(pid, &status, 0) == pid);
    assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

int main(int argc, char **argv)
{
    struct shmid_ds ds;
    if (argc > 1) {
        assert(!shmctl(atoi(argv[1]), IPC_STAT, &ds));
        assert(ds.shm_nattch == 1);
        return 0;
    }
    int sh = shmget(IPC_PRIVATE, 4096, 0600);
    int mq = msgget(IPC_PRIVATE, 0600);
    assert(sh >= 0 && mq >= 0);
    int *p = shmat(sh, NULL, 0);
    assert(p != (void *)-1);
    *p = 54;
    struct { long type; int data; } m = {3, 42};
    assert(!msgsnd(mq, &m, sizeof(int), 0));
    m.type = 1;
    assert(!msgsnd(mq, &m, sizeof(int), 0));
    assert(msgrcv(mq, &m, sizeof(int), 0, MSG_COPY | IPC_NOWAIT) == sizeof(int));
    assert(m.type == 3 && m.data == 42);
    struct msqid_ds ms;
    assert(!msgctl(mq, IPC_STAT, &ms) && ms.msg_qnum == 2 && !ms.msg_rtime);
    assert(msgrcv(mq, &m, sizeof(int), -3, IPC_NOWAIT) == sizeof(int) && m.type == 1);
    pid_t pid = fork();
    if (!pid) {
        assert(!shmctl(sh, IPC_STAT, &ds) && ds.shm_nattch == 2);
        assert(*p == 54);
        *p = 55;
        char id[32];
        snprintf(id, sizeof(id), "%d", sh);
        execl("/glibc/check", "check", id, (char *)NULL);
        _exit(1);
    }
    reap(pid);
    assert(*p == 55);
    pid = fork();
    if (!pid) {
        assert(!unshare(CLONE_NEWIPC));
        assert(msgctl(mq, IPC_STAT, &ms) < 0 && errno == EINVAL);
        assert(shmctl(sh, IPC_STAT, &ds) < 0 && errno == EINVAL);
        request_id("/proc/sys/kernel/shm_next_id", sh);
        assert(shmget(IPC_PRIVATE, 8192, 0600) == sh);
        assert(!shmdt(p));
        assert(!shmctl(sh, IPC_STAT, &ds) && ds.shm_segsz == 8192 && !ds.shm_nattch);
        assert(!shmctl(sh, IPC_RMID, NULL));
        request_id("/proc/sys/kernel/sem_next_id", 1234);
        int sem = semget(IPC_PRIVATE, 1, 0600);
        assert(sem == 1234 && !semctl(sem, 0, IPC_RMID));
        _exit(0);
    }
    reap(pid);
    assert(!shmctl(sh, IPC_STAT, &ds) && ds.shm_nattch == 1 && ds.shm_segsz == 4096);
    assert(!shmctl(sh, IPC_RMID, NULL) && *p == 55);
    assert(!shmdt(p));
    assert(shmctl(sh, IPC_STAT, &ds) < 0 && errno == EINVAL);
    assert(!msgctl(mq, IPC_RMID, NULL));
    puts("PASS MSG_COPY, type selection, fork, exec, IPC namespace, id reuse and deferred removal");
}
