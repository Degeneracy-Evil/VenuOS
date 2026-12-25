// Run as root in a quiet test guest with the default tmpfs mounts.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "FAIL %d %s errno=%d\n", __LINE__, #expr, errno); exit(1); \
} } while (0)

static struct statfs usage(const char *path)
{
    struct statfs st;
    CHECK(statfs(path, &st) == 0);
    CHECK(st.f_bsize == 4096);
    return st;
}

static void check_sparse(const char *dir, unsigned long long capacity)
{
    struct statfs start = usage(dir);
    char path[128];
    snprintf(path, sizeof(path), "%s/sparse-XXXXXX", dir);
    int fd = mkstemp(path);
    CHECK(fd >= 0);
    CHECK(start.f_blocks == capacity);
    off_t end = (capacity + 1) * 4096;
    CHECK(ftruncate(fd, end) == 0);
    CHECK(usage(dir).f_bfree == start.f_bfree);
    CHECK(pwrite(fd, "x", 1, end - 1) == 1);
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && st.st_blocks == 8);
    CHECK(usage(dir).f_bfree + 1 == start.f_bfree);
    CHECK(ftruncate(fd, 0) == 0);
    CHECK(usage(dir).f_bfree == start.f_bfree);
    CHECK(write(fd, "x", 1) == 1);
    CHECK(unlink(path) == 0);
    CHECK(usage(dir).f_bfree + 1 == start.f_bfree);
    CHECK(close(fd) == 0);
    CHECK(usage(dir).f_bfree == start.f_bfree);
    printf("PASS %s %llu KiB sparse/truncate/unlink\n", dir, capacity * 4);
}

int main(void)
{
    char dir[] = "/tmp/quota-XXXXXX";
    CHECK(mkdtemp(dir));
    CHECK(mount("tmpfs", dir, "tmpfs", 0, NULL) == 0);
    unsigned long long blocks = usage(dir).f_blocks;
    CHECK(blocks > 0);
    check_sparse("/tmp", blocks);
    check_sparse("/dev/shm", blocks);
    CHECK(umount(dir) == 0);
    CHECK(mount("tmpfs", dir, "tmpfs", 0, "size=8k") == 0);
    CHECK(usage(dir).f_blocks == 2);
    char path[128];
    snprintf(path, sizeof(path), "%s/file", dir);
    int fd = open(path, O_CREAT | O_EXCL | O_RDWR, 0600);
    CHECK(fd >= 0);
    CHECK(pwrite(fd, "a", 1, 0) == 1);
    CHECK(pwrite(fd, "b", 1, 4096) == 1);
    CHECK(pwrite(fd, "c", 1, 8192) == -1 && errno == ENOSPC);
    CHECK(usage(dir).f_bfree == 0);
    CHECK(ftruncate(fd, 1) == 0);
    CHECK(pwrite(fd, "c", 1, 8192) == 1);
    CHECK(ftruncate(fd, 0) == 0);
    static char data[3 * 4096];
    CHECK(write(fd, data, sizeof(data)) == 8192);
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && st.st_size == 8192 && st.st_blocks == 16);
    CHECK(close(fd) == 0 && unlink(path) == 0);
    CHECK(usage(dir).f_bfree == 2);
    CHECK(umount(dir) == 0 && rmdir(dir) == 0);
    puts("PASS explicit size, ENOSPC, short write and reuse");
    return 0;
}
