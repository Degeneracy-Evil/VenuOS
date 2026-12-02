#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <linux/if_ether.h>
#include <linux/if_packet.h>
#include <net/if.h>
#include <netinet/tcp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/utsname.h>
#include <sys/socket.h>
#include <unistd.h>

static void check(int ok, const char *what) {
    if (!ok) { fprintf(stderr, "MTU_FAIL %s errno=%d\n", what, errno); exit(1); }
}

static uint16_t be16(const unsigned char *p) {
    return (uint16_t)((unsigned)p[0] << 8 | p[1]);
}

static int integer_option(int fd, int level, int option) {
    int value;
    socklen_t len = sizeof(value);
    check(!getsockopt(fd, level, option, &value, &len) && len == sizeof(value), "integer option");
    return value;
}

static void snapshot(int fd, const char *side, const char *phase) {
    struct tcp_info info = {0};
    socklen_t len = sizeof(info);
    check(!getsockopt(fd, IPPROTO_TCP, TCP_INFO, &info, &len) && len >= 88, "tcp_info");
    printf("MTU_INFO phase=%s side=%s maxseg=%d ip_mtu=%d snd_mss=%u rcv_mss=%u advmss=%u pmtu=%u\n",
           phase, side, integer_option(fd, IPPROTO_TCP, TCP_MAXSEG),
           integer_option(fd, IPPROTO_IP, IP_MTU), info.tcpi_snd_mss, info.tcpi_rcv_mss,
           info.tcpi_advmss, info.tcpi_pmtu);
}

/* Synchronized handshake is already over; inspect only the two allocated
   loopback port numbers, both directions, and SYN options of this connection. */
static void wire_mss(int observer, uint16_t active, uint16_t passive) {
    unsigned int advertised[2] = {0};
    unsigned char header[160];
    ssize_t count;
    while ((count = recv(observer, header, sizeof(header), MSG_DONTWAIT)) >= 0) {
        if (count < 40 || header[0] >> 4 != 4 || header[9] != IPPROTO_TCP) continue;
        if (memcmp(header + 12, "\x7f\x00\x00\x01\x7f\x00\x00\x01", 8)) continue;
        unsigned ip = (header[0] & 15u) * 4;
        if (ip < 20 || ip + 20 > (unsigned)count) continue;
        const unsigned char *tcp = header + ip;
        const unsigned flags = tcp[13];
        if (!(flags & 2)) continue;
        int side = (flags & 16) != 0;
        if (be16(tcp) != (side ? passive : active) || be16(tcp + 2) != (side ? active : passive)) continue;
        unsigned end = (tcp[12] >> 4) * 4;
        check(end >= 20 && ip + end <= (unsigned)count, "SYN header length");
        for (unsigned i = 20; i < end;) {
            unsigned kind = tcp[i++];
            if (kind == 0) break;
            if (kind == 1) continue;
            check(i < end && tcp[i] >= 2 && i + tcp[i] - 1 <= end, "TCP option length");
            unsigned length = tcp[i++];
            if (kind == 2) {
                check(length == 4, "MSS length");
                unsigned mss = be16(tcp + i);
                check(!advertised[side] || advertised[side] == mss, "consistent SYN MSS");
                advertised[side] = mss;
            }
            i += length - 2;
        }
    }
    check(errno == EAGAIN && advertised[0] && advertised[1], "captured SYN/SYN-ACK MSS");
    printf("MTU_WIRE syn_mss=%u syn_ack_mss=%u\n", advertised[0], advertised[1]);
}

static unsigned char sent[65536], received[65536];

static void transaction(int sender, int reader, size_t length) {
    size_t done = 0;
    while (done < length) {
        ssize_t n = write(sender, sent + done, length - done);
        if (n < 0 && errno == EINTR) continue;
        check(n > 0, "write");
        done += (size_t)n;
    }
    done = 0;
    size_t first = 0;
    memset(received, 0, length);
    while (done < length) {
        ssize_t n = read(reader, received + done, length - done);
        if (n < 0 && errno == EINTR) continue;
        check(n > 0, "read");
        if (!done) first = (size_t)n;
        done += (size_t)n;
    }
    check(!memcmp(received, sent, length), "content");
    printf("MTU_STREAM bytes=%zu first_read=%zu\n", length, first);
}

int main(int argc, char **argv) {
    int host_info_only = argc == 2 && !strcmp(argv[1], "--info-only");
    check(argc == 1 || host_info_only, "usage: mtu-observe [--info-only]");
    struct utsname os;
    check(!uname(&os), "uname");
    int listener = socket(AF_INET, SOCK_STREAM, 0);
    struct ifreq request = {0};
    strcpy(request.ifr_name, "lo");
    check(listener >= 0 && ioctl(listener, SIOCGIFMTU, &request) == 0, "lo MTU");
    int mtu = request.ifr_mtu;
    check(!ioctl(listener, SIOCGIFINDEX, &request), "lo index");
    printf("MTU_KERNEL release=%s arch=%s lo_mtu=%d\n", os.release, os.machine, mtu);
    int observer = host_info_only ? -1 : socket(AF_PACKET, SOCK_DGRAM, htons(ETH_P_IP));
    struct sockaddr_ll link = {.sll_family = AF_PACKET, .sll_protocol = htons(ETH_P_IP),
                               .sll_ifindex = request.ifr_ifindex};
    if (!host_info_only)
        check(observer >= 0 && !bind(observer, (struct sockaddr *)&link, sizeof(link)), "observe lo SYN");
    struct sockaddr_in addr = {.sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    check(!bind(listener, (struct sockaddr *)&addr, sizeof(addr)) && !listen(listener, 1), "listen");
    socklen_t len = sizeof(addr);
    check(!getsockname(listener, (struct sockaddr *)&addr, &len), "server port");
    uint16_t passive_port = ntohs(addr.sin_port);
    int active = socket(AF_INET, SOCK_STREAM, 0);
    check(active >= 0 && !connect(active, (struct sockaddr *)&addr, len), "connect");
    int passive = accept(listener, NULL, NULL);
    check(passive >= 0 && !getsockname(active, (struct sockaddr *)&addr, &len), "accept");
    if (!host_info_only) {
        wire_mss(observer, ntohs(addr.sin_port), passive_port);
        close(observer);
    }
    snapshot(active, "active", "fresh");
    snapshot(passive, "passive", "fresh");
    for (size_t i = 0; i < sizeof(sent); ++i) sent[i] = (unsigned char)(i ^ (i >> 7));
    transaction(active, passive, 1517);
    snapshot(active, "active", "after1517");
    snapshot(passive, "passive", "after1517");
    transaction(active, passive, sizeof(sent));
    snapshot(active, "active", "after64k");
    snapshot(passive, "passive", "after64k");
    close(passive); close(active); close(listener);
    puts("MTU_DONE");
    return 0;
}
