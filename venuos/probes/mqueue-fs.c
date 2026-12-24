#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <mqueue.h>
#include <stdio.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { perror(#expr); return 1; } } while (0)

int main(void)
{
    char buf[8192];
    struct stat st;
    const char *path = "/tmp/mq-probe/queue";
    CHECK(mkdir("/tmp/mq-probe", 0700) == 0);
    CHECK(mount("none", "/tmp/mq-probe", "mqueue", 0, NULL) == 0);
    CHECK(stat("/tmp/mq-probe", &st) == 0 && (st.st_mode & 01777) == 01777);
    int fd = open(path, O_CREAT | O_EXCL | O_RDWR | O_NONBLOCK, 0600);
    CHECK(fd >= 0 && !(fcntl(fd, F_GETFD) & FD_CLOEXEC));
    CHECK(mq_send(fd, "old", 4, 1) == 0);
    mqd_t peer = mq_open("/queue", O_RDONLY | O_NONBLOCK);
    CHECK(peer != (mqd_t)-1);
    CHECK(unlink(path) == 0);
    CHECK(mq_open("/queue", O_RDONLY) == (mqd_t)-1 && errno == ENOENT);
    mqd_t other = mq_open("/queue", O_CREAT | O_EXCL | O_RDWR | O_NONBLOCK, 0600, NULL);
    CHECK(other != (mqd_t)-1);
    CHECK(mq_receive(other, buf, sizeof buf, NULL) == -1 && errno == EAGAIN);
    CHECK(mq_receive(peer, buf, sizeof buf, NULL) == 4 && !strcmp(buf, "old"));
    CHECK(mq_unlink("/queue") == 0 && stat(path, &st) < 0 && errno == ENOENT);
    CHECK(close(fd) == 0 && mq_close(peer) == 0 && mq_close(other) == 0);
    struct rlimit limit = {0, 0};
    CHECK(setrlimit(RLIMIT_MSGQUEUE, &limit) == 0);
    CHECK(creat(path, 0600) < 0 && errno == EMFILE);
    CHECK(stat(path, &st) < 0 && errno == ENOENT);
    CHECK(umount("/tmp/mq-probe") == 0 && rmdir("/tmp/mq-probe") == 0);
    puts("PASS mqueuefs create, queue descriptor, unlink and independent recreation");
    return 0;
}
