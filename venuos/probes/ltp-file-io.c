// Build with the target musl-gcc -static -O2. Run in a disposable guest.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <unistd.h>

#ifndef SEEK_DATA
#define SEEK_DATA 3
#define SEEK_HOLE 4
#endif

#define CHECK(expr) do { if (!(expr)) { \
    dprintf(2, "FAIL line %d %s errno=%d\n", __LINE__, #expr, errno); \
    _exit(1); } } while (0)

static volatile sig_atomic_t got_io, got_xfsz;

static void mark(int sig)
{
    if (sig == SIGIO)
        got_io = 1;
    if (sig == SIGXFSZ)
        got_xfsz = 1;
}

static void packets(void)
{
    int p[2];
    char buf[16];
    CHECK(!pipe2(p, O_DIRECT | O_NONBLOCK));
    CHECK(write(p[1], "abcd", 4) == 4);
    CHECK(write(p[1], "ef", 2) == 2);
    CHECK(!fcntl(p[1], F_SETFL, O_NONBLOCK));
    CHECK(write(p[1], "g", 1) == 1);
    CHECK(read(p[0], buf, 2) == 2 && !memcmp(buf, "ab", 2));
    CHECK(read(p[0], buf, sizeof buf) == 2 && !memcmp(buf, "ef", 2));
    CHECK(read(p[0], buf, sizeof buf) == 1 && buf[0] == 'g');
    CHECK(read(p[0], buf, sizeof buf) == -1 && errno == EAGAIN);
    CHECK(!close(p[0]) && !close(p[1]));
}

static void sparse(int fd)
{
    struct stat s;
    CHECK(!fallocate(fd, FALLOC_FL_KEEP_SIZE, 8192, 4096));
    CHECK(!fstat(fd, &s) && s.st_size == 0 && s.st_blocks == 8);
    CHECK(!ftruncate(fd, 12288));
    CHECK(lseek(fd, 0, SEEK_DATA) == 8192);
    CHECK(pwrite(fd, "X", 1, 0) == 1);
    CHECK(lseek(fd, 0, SEEK_HOLE) == 4096);
    CHECK(!fallocate(fd, FALLOC_FL_KEEP_SIZE | FALLOC_FL_PUNCH_HOLE, 0, 4096));
    CHECK(lseek(fd, 0, SEEK_DATA) == 8192);
    char c = 'X';
    CHECK(pread(fd, &c, 1, 0) == 1 && c == 0);
    CHECK(lseek(fd, 0, SEEK_HOLE) == 0);
    CHECK(lseek(fd, 12288, SEEK_DATA) == -1 && errno == ENXIO);
    CHECK(!ftruncate(fd, 0));
}

static void leases(const char *path)
{
    CHECK(signal(SIGIO, mark) != SIG_ERR);
    int reader = open(path, O_RDONLY);
    int same = dup(reader);
    CHECK(reader >= 0 && same >= 0);
    CHECK(!fcntl(reader, F_SETLEASE, F_RDLCK));
    CHECK(!close(reader));
    CHECK(fcntl(same, F_GETLEASE) == F_RDLCK);
    CHECK(open(path, O_WRONLY | O_NONBLOCK) == -1 && errno == EAGAIN);
    CHECK(got_io && fcntl(same, F_GETLEASE) == F_UNLCK);
    CHECK(!close(same));
}

static void limits(int fd)
{
    struct rlimit prev;
    CHECK(signal(SIGXFSZ, mark) != SIG_ERR);
    CHECK(!getrlimit(RLIMIT_FSIZE, &prev));
    struct rlimit limit = {4, prev.rlim_max};
    CHECK(!setrlimit(RLIMIT_FSIZE, &limit));
    CHECK(pwrite(fd, "abcd", 4, 2) == 2 && !got_xfsz);
    CHECK(pwrite(fd, "x", 1, 4) == -1 && errno == EFBIG && got_xfsz);
    got_xfsz = 0;
    CHECK(ftruncate(fd, 5) == -1 && errno == EFBIG && got_xfsz);
    CHECK(!setrlimit(RLIMIT_FSIZE, &prev));
}

int main(void)
{
    char path[] = "/tmp/io-probe-XXXXXX";
    int fd = mkstemp(path);
    CHECK(fd >= 0);
    packets();
    sparse(fd);
    limits(fd);
    CHECK(!close(fd));
    leases(path);
    CHECK(!unlink(path));
    puts("PASS packet boundaries, sparse allocation, file limits and lease break");
    return 0;
}
