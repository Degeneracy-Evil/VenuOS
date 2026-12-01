#define _GNU_SOURCE
#include <arpa/inet.h>
#include <netinet/tcp.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/socket.h>
#include <unistd.h>

static void check(int ok, const char *operation) {
    if (!ok) { perror(operation); exit(1); }
}

static void observe(int fd, const char *side, int wanted) {
    struct tcp_info info = {0};
    socklen_t len = sizeof(info);
    check(getsockopt(fd, IPPROTO_TCP, TCP_INFO, &info, &len) == 0, "TCP_INFO");
    if (len < offsetof(struct tcp_info, tcpi_ato) + sizeof(info.tcpi_ato)) {
        fputs("short TCP_INFO result\n", stderr);
        exit(1);
    }
    int actual = -1;
    socklen_t ndlen = sizeof(actual);
    check(getsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &actual, &ndlen) == 0, "TCP_NODELAY");
    if (actual != wanted) { fputs("TCP_NODELAY mismatch\n", stderr); exit(1); }
    printf("TCP_STATE side=%s nodelay=%d ato_us=%u\n", side, actual, info.tcpi_ato);
}

int main(void) {
    struct sockaddr_in addr = {.sin_family=AF_INET, .sin_addr.s_addr=htonl(INADDR_LOOPBACK)};
    socklen_t len=sizeof(addr);
    int server=socket(AF_INET, SOCK_STREAM, 0);
    check(server>=0 && bind(server,(void*)&addr,len)==0 && listen(server,4)==0 &&
          getsockname(server,(void*)&addr,&len)==0,"listener");
    for (int mode=0; mode<2; ++mode) {
        int active=socket(AF_INET,SOCK_STREAM,0);
        check(active>=0,"socket");
        if (mode) check(setsockopt(active, IPPROTO_TCP, TCP_NODELAY, &mode, sizeof(mode))==0,"set active");
        check(connect(active,(void*)&addr,len)==0, "connect");
        int passive=accept(server,NULL,NULL);
        check(passive>=0,"accept");
        if (mode) check(setsockopt(passive, IPPROTO_TCP, TCP_NODELAY, &mode, sizeof(mode))==0,"set passive");
        observe(active,"active",mode);
        observe(passive,"passive",mode);
        close(active);
        close(passive);
    }
    puts("TCP_STATE_OK");
    close(server);
    return 0;
}
