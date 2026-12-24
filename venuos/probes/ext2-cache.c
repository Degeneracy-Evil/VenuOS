// Use a disposable 32 MiB ext2 image with 128-byte inodes at /glibc/probe.ext2.
// Example creation: truncate -s 32M probe.ext2 && mkfs.ext2 -F -I 128 -b 1024 probe.ext2
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/xattr.h>
#include <unistd.h>

#define CHECK(e) do { if (!(e)) { dprintf(2, "FAIL %d %s errno=%d\n", __LINE__, #e, errno); _exit(1); } } while (0)
#define MNT "/tmp/probe"
#define DATA MNT "/data"

static void test_dir(int create)
{
    char path[300];
    for (int i = 0; i < 96; i++) {
        snprintf(path, sizeof(path), MNT "/file_%0220d", i);
        if (create) {
            int fd = open(path, O_CREAT | O_EXCL | O_RDWR, 0600);
            CHECK(fd >= 0 && write(fd, &i, sizeof(i)) == sizeof(i));
            CHECK(close(fd) == 0);
        } else {
            int fd = open(path, O_RDONLY), value;
            CHECK(fd >= 0 && read(fd, &value, sizeof(value)) == sizeof(value) && value == i);
            CHECK(close(fd) == 0 && unlink(path) == 0);
        }
    }
}

// Cross direct, single and double indirect boundaries, including a
// partial final block and an already allocated block in the middle.
static void test_runs(int create)
{
    enum { full = 1536, tail = 377 };
    unsigned char data[1024], expected[1024];
    int fd = open(MNT "/runs", create ? O_CREAT | O_EXCL | O_RDWR : O_RDONLY, 0600);
    CHECK(fd >= 0);
    if (create) {
        CHECK(pwrite(fd, "P", 1, 303 * 1024 + 1) == 1 && fsync(fd) == 0);
    }
    for (int block = 0; block <= full; ++block) {
        size_t n = block == full ? tail : sizeof(data);
        for (size_t j = 0; j < n; ++j)
            expected[j] = (unsigned char)(block + (block >> 8) * 7 + j * 3);
        if (create) {
            CHECK(write(fd, expected, n) == (ssize_t)n);
        } else {
            CHECK(read(fd, data, n) == (ssize_t)n && !memcmp(data, expected, n));
        }
    }
    if (create) {
        CHECK(fsync(fd) == 0);
    } else {
        CHECK(read(fd, data, 1) == 0);
        CHECK(unlink(MNT "/runs") == 0);
        puts("PASS indirect runs, existing block and partial EOF across remount");
    }
    CHECK(close(fd) == 0);
}

int main(void)
{
    // Keep block IO independent of the filesystem supplying the test data.
    char chunk[16384];
    int src = open("/glibc/probe.ext2", O_RDONLY);
    int image = open("/tmp/probe.ext2", O_CREAT | O_RDWR | O_EXCL, 0600);
    CHECK(src >= 0 && image >= 0);
    ssize_t n;
    while ((n = read(src, chunk, sizeof(chunk))) > 0)
        CHECK(write(image, chunk, n) == n);
    CHECK(n == 0 && close(src) == 0);
    int ctl = open("/dev/loop-control", O_RDWR);
    CHECK(ctl >= 0);
    int dev = ioctl(ctl, 0x4c82, 0);
    CHECK(dev >= 0 && close(ctl) == 0);
    char loop[64];
    snprintf(loop, sizeof(loop), "/dev/loop%d", dev);
    int block = open(loop, O_RDWR);
    CHECK(block >= 0 && image >= 0 && ioctl(block, 0x4c00, image) == 0);
    CHECK(close(image) == 0 && mkdir(MNT, 0755) == 0);
    CHECK(mount(loop, MNT, "ext2", 0, NULL) == 0);
    puts("Mounted test volume");
    test_dir(1);
    test_runs(1);
    char bytes[8192], out[8192];
    memset(bytes, 0x3b, sizeof(bytes));
    int fd = open(DATA, O_CREAT | O_RDWR, 0600);
    CHECK(fd >= 0 && write(fd, bytes, sizeof(bytes)) == sizeof(bytes));
    CHECK(fsetxattr(fd, "user.probe", "ok", 2, XATTR_CREATE) == 0);
    CHECK(close(fd) == 0 && umount(MNT) == 0);
    CHECK(mount(loop, MNT, "ext2", 0, NULL) == 0);
    puts("Remounted test volume");
    test_dir(0);
    test_runs(0);
    fd = open(DATA, O_RDONLY);
    CHECK(fd >= 0 && fgetxattr(fd, "user.probe", out, sizeof(out)) == 2 && !memcmp(out, "ok", 2));
    puts("PASS indirect directory growth and external xattrs across remount");
    struct iovec vec = { .iov_base = out, .iov_len = sizeof(out) };
    CHECK(syscall(SYS_preadv2, fd, &vec, 1, 0L, 0L, 8) == -1 && errno == EAGAIN);
    CHECK(syscall(SYS_readahead, fd, 0L, 4096UL) == 0);
    CHECK(syscall(SYS_preadv2, fd, &vec, 1, 0L, 0L, 8) == 4096);
    CHECK(posix_fadvise(fd, 4096, 4096, POSIX_FADV_WILLNEED) == 0);
    CHECK(syscall(SYS_preadv2, fd, &vec, 1, 0L, 0L, 8) == sizeof(out));
    CHECK(!memcmp(bytes, out, sizeof(out)) && lseek(fd, 0, SEEK_CUR) == 0);
    CHECK(close(fd) == 0 && unlink(DATA) == 0 && umount(MNT) == 0);
    CHECK(ioctl(block, 0x4c01, 0) == 0 && close(block) == 0);
    puts("PASS NOWAIT cache miss, short and complete reads, unchanged position");
    return 0;
}
