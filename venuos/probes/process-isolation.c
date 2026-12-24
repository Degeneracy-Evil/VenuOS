// Build with a target musl-gcc -static -O2. Run as root in a disposable guest.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <mqueue.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    dprintf(2, "FAIL line %d %s errno=%d\n", __LINE__, #expr, errno); \
    _exit(1); } } while (0)

static void put(const char *path, const char *value)
{
    int fd = open(path, O_WRONLY);
    CHECK(fd >= 0);
    CHECK(write(fd, value, strlen(value)) == (ssize_t)strlen(value));
    CHECK(!close(fd));
}

static int get(const char *path, const char *prefix)
{
    char buf[128] = {0};
    int fd = open(path, O_RDONLY);
    CHECK(fd >= 0);
    CHECK(read(fd, buf, sizeof(buf) - 1) > 0);
    CHECK(!close(fd));
    CHECK(!strncmp(buf, prefix, strlen(prefix)));
    return atoi(buf + strlen(prefix));
}

static void reap(pid_t child)
{
    int status;
    CHECK(child > 0 && waitpid(child, &status, 0) == child);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

static long long now(void)
{
    struct timespec t;
    CHECK(!clock_gettime(CLOCK_MONOTONIC, &t));
    return t.tv_sec * 1000000000LL + t.tv_nsec;
}

static void wait_checks(void)
{
    int gate[2];
    CHECK(!pipe(gate));
    pid_t pid = fork();
    if (pid == 0) {
        char buf;
        close(gate[1]);
        CHECK(read(gate[0], &buf, 1) == 0);
        _exit(0);
    }
    CHECK(pid > 0);
    CHECK(!waitpid(pid, NULL, WNOHANG));
    close(gate[0]);
    close(gate[1]);
    siginfo_t info;
    for (int i = 0; i < 2; i++) {
        CHECK(!waitid(P_PID, pid, &info, WEXITED | WNOWAIT));
        CHECK(info.si_pid == pid && info.si_status == 0 && info.si_code == CLD_EXITED);
    }
    reap(pid);
    CHECK(waitpid(-1, NULL, WNOHANG) == -1 && errno == ECHILD);
    CHECK(waitid(P_ALL, 0, &info, WEXITED | WNOHANG) == -1 && errno == ECHILD);

    // Observe every exit before timing reaping, so scheduling is excluded.
    pid_t children[64];
    for (int i = 0; i < 64; i++) {
        children[i] = fork();
        if (!children[i])
            _exit(0);
        CHECK(children[i] > 0);
    }
    for (int i = 0; i < 64; i++)
        CHECK(!waitid(P_PID, children[i], &info, WEXITED | WNOWAIT));
    long long start = now();
    for (int i = 63; i >= 0; i--)
        reap(children[i]);
    dprintf(1, "PASS wait observed_reap_ns=%lld\n", (now() - start) / 64);
}

#define TAG "/proc/sys/net/ipv4/conf/lo/tag"
#define DEFAULT_TAG "/proc/sys/net/ipv4/conf/default/tag"
#define MSG_DEFAULT "/proc/sys/fs/mqueue/msg_default"
#define QUEUE "/venuos-isolation"
#define MOUNT "/tmp/venuos-mq"

static void namespaces(void)
{
    struct mq_attr attr = {.mq_maxmsg = 2, .mq_msgsize = 32};
    mqd_t original = mq_open(QUEUE, O_CREAT | O_EXCL | O_RDWR | O_NONBLOCK, 0600, &attr);
    CHECK(original != (mqd_t)-1);
    int tag = get(TAG, ""), def = get(MSG_DEFAULT, "");
    CHECK(!mkdir(MOUNT, 0755));
    pid_t pid = fork();
    if (!pid) {
        int ipc = open("/proc/self/ns/ipc", O_RDONLY);
        CHECK(ipc >= 0);
        CHECK(!unshare(CLONE_NEWIPC | CLONE_NEWNET));
        CHECK(mq_open(QUEUE, O_RDWR) == (mqd_t)-1 && errno == ENOENT);
        CHECK(!mount("none", MOUNT, "mqueue", 0, NULL));
        CHECK(access(MOUNT QUEUE, F_OK) < 0 && errno == ENOENT);
        CHECK(!access("/dev/mqueue" QUEUE, F_OK));
        put(MSG_DEFAULT, "3");
        mqd_t fresh = mq_open(QUEUE, O_CREAT | O_EXCL | O_RDWR | O_NONBLOCK, 0600, NULL);
        CHECK(fresh != (mqd_t)-1 && !mq_getattr(fresh, &attr) && attr.mq_maxmsg == 3);
        CHECK(!access(MOUNT QUEUE, F_OK));
        CHECK(!mq_unlink(QUEUE));
        CHECK(!mq_send(fresh, "new", 4, 0));
        CHECK(!mq_send(original, "old", 4, 0));
        CHECK(!umount(MOUNT));
        CHECK(!setns(ipc, CLONE_NEWIPC));
        CHECK(!close(ipc));
        CHECK(get(MSG_DEFAULT, "") == def);
        char buf[8192];
        CHECK(mq_receive(fresh, buf, sizeof(buf), NULL) == 4 && !strcmp(buf, "new"));
        CHECK(!mq_close(fresh));
        CHECK(get(TAG, "") == 0);
        put(TAG, "137\n");
        CHECK(get(TAG, "") == 137 && get(DEFAULT_TAG, "") == 0);
        put(TAG, "2");
        CHECK(get(TAG, "") == 2);
        _exit(0);
    }
    reap(pid);
    CHECK(!rmdir(MOUNT));
    CHECK(get(TAG, "") == tag && get(MSG_DEFAULT, "") == def);
    char message[32];
    CHECK(mq_receive(original, message, sizeof(message), NULL) == 4 && !strcmp(message, "old"));
    CHECK(!mq_unlink(QUEUE) && !mq_close(original));
    pid = fork();
    if (!pid) {
        CHECK(!setuid(65534));
        CHECK(unshare(CLONE_NEWNET | CLONE_NEWIPC) == -1 && errno == EPERM);
        CHECK(get(TAG, "") == tag);
        _exit(0);
    }
    reap(pid);
    int parent_ns = open("/proc/self/ns/pid", O_RDONLY);
    CHECK(parent_ns >= 0);
    CHECK(!unshare(CLONE_NEWPID));
    pid = fork();
    if (!pid) {
        CHECK(getpid() == 1);
        CHECK(setns(parent_ns, CLONE_NEWPID) == -1 && errno == EINVAL);
        _exit(0);
    }
    reap(pid);
    CHECK(!close(parent_ns));
    puts("PASS namespaces");
}

#define CG "/tmp/venuos-cg"
#define PARENT CG "/probe"
#define LEAF PARENT "/leaf"

static void cgroups(void)
{
    CHECK(!mkdir(CG, 0755));
    CHECK(!mount("none", CG, "cgroup2", 0, NULL));
    CHECK(!mkdir(PARENT, 0755) && !mkdir(LEAF, 0755));
    CHECK(get(PARENT "/cgroup.events", "populated ") == 0);
    put(LEAF "/cgroup.procs", "0");
    CHECK(get(PARENT "/cgroup.events", "populated ") == 1);
    CHECK(get(LEAF "/cgroup.events", "populated ") == 1);
    put(CG "/cgroup.procs", "0");
    CHECK(get(PARENT "/cgroup.events", "populated ") == 0);
    CHECK(!rmdir(LEAF) && !rmdir(PARENT));
    CHECK(!umount(CG) && !rmdir(CG));
    puts("PASS cgroups");
}

int main(void)
{
    void (*checks[])(void) = {wait_checks, cgroups, namespaces};
    for (unsigned i = 0; i < sizeof(checks) / sizeof(*checks); i++) {
        pid_t pid = fork();
        if (!pid) {
            checks[i]();
            exit(0);
        }
        reap(pid);
    }
    return 0;
}
