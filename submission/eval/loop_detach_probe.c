// Build with -static. Run as root in a fresh, disposable VenuOS guest only.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/loop.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <unistd.h>

#define CHECK(expr) do {                                                      \
    if (!(expr)) {                                                            \
        fprintf(stderr, "FAIL line %d: %s (errno %d)\n", __LINE__, #expr, errno); \
        exit(1);                                                              \
    }                                                                         \
} while (0)

int main(void)
{
    char path[64], image[] = "/tmp/loop-probe.XXXXXX";
    struct loop_info64 info;
    int ctl = open("/dev/loop-control", O_RDWR);
    CHECK(ctl >= 0);
    int id = ioctl(ctl, LOOP_CTL_GET_FREE, 0);
    CHECK(id >= 0);
    CHECK(close(ctl) == 0);
    snprintf(path, sizeof(path), "/dev/loop%d", id);

    int file = mkstemp(image);
    CHECK(file >= 0);
    CHECK(unlink(image) == 0);
    CHECK(ftruncate(file, 4096) == 0);
    CHECK(pwrite(file, "X", 1, 0) == 1);

    int first = open(path, O_RDWR);
    CHECK(first >= 0);
    CHECK(ioctl(first, LOOP_SET_FD, file) == 0);
    int other = open(path, O_RDONLY);
    CHECK(other >= 0);
    CHECK(ioctl(first, LOOP_CLR_FD, 0) == 0);
    CHECK(close(first) == 0);
    CHECK(ioctl(other, LOOP_GET_STATUS64, &info) == 0);
    CHECK(info.lo_flags & LO_FLAGS_AUTOCLEAR);
    char byte;
    CHECK(pread(other, &byte, 1, 0) == 1 && byte == 'X');
    CHECK(close(other) == 0);

    // The last independent opener released the binding. With just one
    // opener a subsequent detach must allow immediate reuse of this fd.
    first = open(path, O_RDWR);
    CHECK(first >= 0);
    CHECK(ioctl(first, LOOP_GET_STATUS64, &info) == -1 && errno == ENXIO);
    CHECK(ioctl(first, LOOP_SET_FD, file) == 0);
    CHECK(ioctl(first, LOOP_CLR_FD, 0) == 0);
    CHECK(ioctl(first, LOOP_GET_STATUS64, &info) == -1 && errno == ENXIO);
    CHECK(ioctl(first, LOOP_SET_FD, file) == 0);
    CHECK(ioctl(first, LOOP_CLR_FD, 0) == 0);
    CHECK(close(first) == 0);
    CHECK(close(file) == 0);
    puts("LOOP DETACH OK");
    return 0;
}
