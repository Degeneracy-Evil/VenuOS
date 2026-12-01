#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <netinet/tcp.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

static void check(int ok, const char *step) {
    if (!ok) {
        fprintf(stderr, "remote TCP check failed at %s (errno=%d)\n", step, errno);
        exit(1);
    }
}

static void observe(int fd, const char *side, int wanted) {
    struct tcp_info info = {0};
    int nodelay = -1;
    socklen_t size = sizeof(info);
    check(getsockopt(fd, IPPROTO_TCP, TCP_INFO, &info, &size) == 0, "TCP_INFO");
    size = sizeof(nodelay);
    check(getsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &nodelay, &size) == 0, "TCP_NODELAY");
    printf("EXTERNAL_TCP side=%s ato=%u nodelay=%d\n", side, info.tcpi_ato, nodelay);
    check(info.tcpi_ato == 10000 && nodelay == wanted, "external socket options");
}

static void stream(int fd, const char *side) {
    struct sockaddr_in addr = {0};
    socklen_t len = sizeof(addr);
    check(getpeername(fd, (void *)&addr, &len) == 0 && addr.sin_family == AF_INET &&
          (ntohl(addr.sin_addr.s_addr) >> 24) != 127, "external peer");
    check(getsockname(fd, (void *)&addr, &len) == 0 && addr.sin_family == AF_INET &&
          (ntohl(addr.sin_addr.s_addr) >> 24) != 127, "external local address");
    observe(fd, side, 0);
    int one = 1;
    check(setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one)) == 0, "enable NODELAY");
    observe(fd, side, 1);
    char buf[2] = {0};
    check(recv(fd, buf, sizeof(buf), MSG_DONTWAIT) == -1 &&
          (errno == EAGAIN || errno == EWOULDBLOCK), "empty nonblocking read");
    check(write(fd, "P", 1) == 1, "ready");
    check(recv(fd, buf, 1, MSG_PEEK) == 1 && buf[0] == 'a', "peek");
    size_t got = 0;
    while (got < sizeof(buf)) {
        ssize_t n = read(fd, buf + got, sizeof(buf) - got);
        check(n > 0, "read all bytes");
        got += (size_t)n;
    }
    check(memcmp(buf, "ab", 2) == 0 && read(fd, buf, 1) == 0, "stream EOF");
    check(write(fd, "R", 1) == 1, "reply after peer half-close");
}

int main(int argc, char **argv) {
    check(argc == 2, "host service port");
    int listener = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in local = {.sin_family = AF_INET, .sin_port = htons(37731)};
    check(listener >= 0 && bind(listener, (void *)&local, sizeof(local)) == 0 &&
          listen(listener, 1) == 0, "listen on guest NIC");
    int client = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in peer = {.sin_family = AF_INET, .sin_port = htons(atoi(argv[1]))};
    check(inet_pton(AF_INET, "10.0.2.2", &peer.sin_addr) == 1 && client >= 0 &&
          connect(client, (void *)&peer, sizeof(peer)) == 0, "connect to host service");
    stream(client, "active");
    close(client);
    int child = accept(listener, NULL, NULL);
    check(child >= 0, "accept host-forwarded socket");
    stream(child, "passive");
    close(child);
    close(listener);
    puts("EXTERNAL_TCP_OK");
    return 0;
}
