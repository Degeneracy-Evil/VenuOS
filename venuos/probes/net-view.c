// Network-namespace control plane and abstract UNIX bind isolation.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <net/if.h>
#include <sched.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(e) do { if (!(e)) { dprintf(2, "FAIL %d %s errno=%d\n", __LINE__, #e, errno); _exit(1); } } while (0)

static const struct sockaddr_un address = { .sun_family = AF_UNIX, .sun_path = "\0domain\0token" };
#define ADDR ((const struct sockaddr *)&address)
#define LEN (offsetof(struct sockaddr_un, sun_path) + 13)

static int endpoint(int type)
{
    int s = socket(AF_UNIX, type, 0);
    CHECK(s >= 0 && bind(s, ADDR, LEN) == 0);
    return s;
}

static int check_mtu(int s)
{
    struct ifreq iface = { .ifr_name = "lo" };
    CHECK(ioctl(s, SIOCGIFMTU, &iface) == 0);
    int fd = open("/sys/class/net/lo/mtu", O_RDONLY);
    char buf[32] = {0};
    CHECK(fd >= 0 && read(fd, buf, sizeof(buf)-1) > 0 && close(fd) == 0);
    CHECK(atoi(buf) == iface.ifr_mtu);
    return iface.ifr_mtu;
}

int main(void)
{
    int server = endpoint(SOCK_DGRAM), other = endpoint(SOCK_STREAM);
    int sender = socket(AF_UNIX, SOCK_DGRAM, 0);
    CHECK(sender >= 0 && close(other) == 0);
    int mtu = check_mtu(sender);
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (pid == 0) {
        CHECK(unshare(CLONE_NEWNET) == 0);
        int local = socket(AF_UNIX, SOCK_DGRAM, 0);
        CHECK(local >= 0);
        CHECK(sendto(local, "X", 1, 0, ADDR, LEN) < 0 && errno == ECONNREFUSED);
        int private_socket = endpoint(SOCK_DGRAM);
        CHECK(sendto(local, "C", 1, 0, ADDR, LEN) == 1);
        char c;
        CHECK(recv(private_socket, &c, 1, MSG_DONTWAIT) == 1 && c == 'C');
        CHECK(sendto(sender, "P", 1, 0, ADDR, LEN) == 1);
        struct ifreq iface = { .ifr_name = "lo" };
        CHECK(ioctl(local, SIOCGIFFLAGS, &iface) == 0 && !(iface.ifr_flags & IFF_UP));
        iface.ifr_flags |= IFF_UP;
        CHECK(ioctl(local, SIOCSIFFLAGS, &iface) == 0);
        CHECK(ioctl(local, SIOCGIFFLAGS, &iface) == 0 && (iface.ifr_flags & IFF_UP));
        iface.ifr_mtu = 1300;
        CHECK(ioctl(local, SIOCSIFMTU, &iface) == 0 && check_mtu(local) == 1300);
        CHECK(access("/sys/class/net/eth0", F_OK) < 0 && errno == ENOENT);
        CHECK(close(private_socket) == 0 && close(local) == 0);
        _exit(0);
    }
    int status;
    CHECK(waitpid(pid, &status, 0) == pid && status == 0);
    CHECK(check_mtu(sender) == mtu);
    char c;
    CHECK(recv(server, &c, 1, MSG_DONTWAIT) == 1 && c == 'P');
    CHECK(close(server) == 0 && close(sender) == 0);
    CHECK(close(endpoint(SOCK_DGRAM)) == 0);
    puts("PASS abstract names by type and namespace, inherited socket, loopback ioctl and sysfs");
    return 0;
}
