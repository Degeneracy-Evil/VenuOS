// Check AF_UNSPEC teardown and repeated use of the same descriptor.
#include <arpa/inet.h>
#include <errno.h>
#include <stdio.h>
#include <sys/socket.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) { perror(#x); return __LINE__; } } while (0)

int main(void)
{
    struct sockaddr_in addr = { .sin_family = AF_INET,
        .sin_addr.s_addr = htonl(INADDR_LOOPBACK) };
    struct sockaddr unspec = { .sa_family = AF_UNSPEC }, peer;
    socklen_t n = sizeof(addr);
    int server = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(server >= 0);
    CHECK(bind(server, (void *)&addr, sizeof(addr)) == 0);
    CHECK(listen(server, 4) == 0);
    CHECK(getsockname(server, (void *)&addr, &n) == 0 && addr.sin_port);
    for (int pass = 0; pass < 2; pass++) {
        int fd = socket(AF_INET, pass ? SOCK_STREAM : SOCK_DGRAM, 0);
        CHECK(fd >= 0);
        int budget = 4096;
        CHECK(setsockopt(fd, SOL_SOCKET, SO_SNDBUF, &budget, sizeof(budget)) == 0);
        n = sizeof(budget);
        CHECK(getsockopt(fd, SOL_SOCKET, SO_SNDBUF, &budget, &n) == 0 && budget == 8192);
        for (int i = 0; i < 2; i++) {
            CHECK(connect(fd, (void *)&addr, sizeof(addr)) == 0);
            n = sizeof(peer);
            CHECK(getpeername(fd, &peer, &n) == 0 && peer.sa_family == AF_INET);
            if (pass) {
                int c = accept(server, NULL, NULL);
                char ch;
                CHECK(c >= 0 && send(fd, "x", 1, 0) == 1);
                CHECK(recv(c, &ch, 1, 0) == 1 && ch == 'x');
                close(c);
            }
            CHECK(connect(fd, &unspec, sizeof(unspec)) == 0);
            CHECK(getpeername(fd, &peer, &n) < 0 && errno == ENOTCONN);
        }
        close(fd);
    }
    close(server);
    puts("socket-reconnect OK");
    return 0;
}
