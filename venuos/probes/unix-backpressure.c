// Exercise datagram admission, sender wakeups and sendfile cursor handling.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/sendfile.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) { perror(#x); exit(1); } } while (0)

static int fill(int fd, struct sockaddr_un *addr)
{
    for (int i = 0; i < 4096; i++) {
        ssize_t n = addr ? sendto(fd, "a", 1, MSG_DONTWAIT,
                                  (void *)addr, sizeof(*addr))
                         : send(fd, "a", 1, MSG_DONTWAIT);
        if (n < 0) {
            CHECK(errno == EAGAIN && i > 0);
            return i;
        }
        CHECK(n == 1);
    }
    fprintf(stderr, "queue did not apply backpressure\n");
    exit(1);
}

static void check_wakeup(int tx, int rx, int count, struct sockaddr_un *addr)
{
    char buf[8];
    int status;
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        close(rx);
        alarm(5);
        if (addr)
            CHECK(sendto(tx, "wake", 4, 0, (void *)addr, sizeof(*addr)) == 4);
        else
            CHECK(write(tx, "wake", 4) == 4);
        _exit(0);
    }
    usleep(50000);
    CHECK(waitpid(pid, &status, WNOHANG) == 0);
    for (int i = 0; i < count; i++)
        CHECK(read(rx, buf, sizeof(buf)) == 1);
    CHECK(waitpid(pid, &status, 0) == pid && status == 0);
    CHECK(read(rx, buf, sizeof(buf)) == 4 && !memcmp(buf, "wake", 4));
}

static void check_pair(int type)
{
    char path[] = "/tmp/packet-XXXXXX";
    int s[2], fd = mkstemp(path);
    CHECK(fd >= 0);
    CHECK(unlink(path) == 0);
    CHECK(write(fd, "XYZ", 3) == 3);
    CHECK(lseek(fd, 0, SEEK_SET) == 0);
    CHECK(socketpair(AF_UNIX, type | SOCK_NONBLOCK, 0, s) == 0);
    int count = fill(s[0], NULL);
    struct pollfd p = { .fd = s[0], .events = POLLOUT };
    CHECK(poll(&p, 1, 0) == 0);
    CHECK(sendfile(s[0], fd, NULL, 1) < 0 && errno == EAGAIN);
    CHECK(lseek(fd, 0, SEEK_CUR) == 0);
    char c;
    CHECK(recv(s[1], &c, 1, MSG_PEEK) == 1 && c == 'a');
    CHECK(poll(&p, 1, 0) == 0);
    CHECK(read(s[1], &c, 1) == 1 && c == 'a');
    CHECK(sendfile(s[0], fd, NULL, 1) == 1);
    CHECK(lseek(fd, 0, SEEK_CUR) == 1);
    for (int i = 1; i < count; i++)
        CHECK(read(s[1], &c, 1) == 1 && c == 'a');
    CHECK(read(s[1], &c, 1) == 1 && c == 'X');
    CHECK(poll(&p, 1, 0) == 1 && (p.revents & POLLOUT));
    CHECK(fcntl(s[0], F_SETFL, 0) == 0);
    count = fill(s[0], NULL);
    check_wakeup(s[0], s[1], count, NULL);
    close(fd);
    close(s[0]);
    close(s[1]);
}

int main(void)
{
    alarm(20);
    check_pair(SOCK_DGRAM);
    check_pair(SOCK_SEQPACKET);
    int tx = socket(AF_UNIX, SOCK_DGRAM, 0);
    int rx = socket(AF_UNIX, SOCK_DGRAM, 0);
    CHECK(tx >= 0 && rx >= 0);
    struct sockaddr_un addr = { .sun_family = AF_UNIX };
    snprintf(addr.sun_path + 1, sizeof(addr.sun_path) - 1, "queue-%d", getpid());
    CHECK(bind(rx, (void *)&addr, sizeof(addr)) == 0);
    check_wakeup(tx, rx, fill(tx, &addr), &addr);
    close(tx);
    close(rx);
    puts("unix backpressure PASS");
    return 0;
}
