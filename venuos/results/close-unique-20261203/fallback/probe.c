#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <string.h>
#include <sys/file.h>
#include <sys/wait.h>
#include <unistd.h>
#include <time.h>

static void check(int ok, const char *op) {
    if (!ok) { fprintf(stderr, "CLOSE_FAIL %s (%d)\n", op, errno); exit(1); }
}
static uint64_t now(void) {
    struct timespec t;
    check(clock_gettime(CLOCK_MONOTONIC, &t) == 0, "clock");
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}
static void join(pid_t child) {
    int status;
    check(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 0, "child");
}
static void posix_probe(const char *name, int expected) {
    pid_t p = fork();
    check(p >= 0, "fork");
    if (p == 0) {
        struct flock lock = {.l_type = F_WRLCK, .l_whence = SEEK_SET};
        int fd = open(name, O_RDWR);
        check(fd >= 0, "posix open");
        int rc = fcntl(fd, F_SETLK, &lock);
        _exit(expected ? rc != 0 : !(rc == -1 && (errno == EACCES || errno == EAGAIN)));
    }
    join(p);
}
static void abi(void) {
    char name[] = "/tmp/close-unique-XXXXXX";
    int fd = mkstemp(name);
    check(fd >= 0, "mkstemp");
    int alias = dup(fd), other = open(name, O_RDWR);
    check(alias >= 0 && other >= 0, "dup");
    check(flock(fd, LOCK_EX) == 0 && close(fd) == 0, "first flock close");
    check(flock(other, LOCK_EX | LOCK_NB) == -1 && errno == EWOULDBLOCK, "premature flock release");
    check(close(alias) == 0 && flock(other, LOCK_EX | LOCK_NB) == 0, "last flock close");
    check(flock(other, LOCK_UN) == 0, "unlock");
    alias = dup(other);
    struct flock lock = {.l_type = F_WRLCK, .l_whence = SEEK_SET};
    check(alias >= 0 && fcntl(other, F_SETLK, &lock) == 0, "fcntl");
    posix_probe(name, 0);
    check(close(alias) == 0, "fcntl alias close");
    posix_probe(name, 1);
    check(close(other) == 0 && unlink(name) == 0, "cleanup");
    puts("CLOSE_ABI_OK");
}
int main(int argc, char **argv) {
    abi();
    if (argc != 2) return 0;
    enum { workers = 12, count = 2048 };
    int block[2], ready[2];
    pid_t kids[workers];
    check(pipe(block) == 0 && pipe(ready) == 0, "pipes");
    for (int i = 0; i < workers; ++i) {
        kids[i] = fork(); check(kids[i] >= 0, "worker");
        if (!kids[i]) {
            char byte = 1;
            close(block[1]);
            check(write(ready[1], &byte, 1) == 1, "ready");
            _exit(read(block[0], &byte, 1) != 0);
        }
    }
    for (int i = 0; i < workers; ++i) {
        char byte;
        check(read(ready[0], &byte, 1) == 1, "readiness");
    }
    int kept = open(argv[1], O_RDONLY);
    check(kept >= 0, "kept");
    for (int r = 0; r < 5; ++r) {
        uint64_t start = now();
        for (int i = 0; i < count; ++i) {
            int fd = open(argv[1], O_RDONLY);
            char byte;
            check(fd >= 0 && read(fd, &byte, 1) == 1 && close(fd) == 0, "read close");
        }
        printf("READ_CLOSE_ROUND %d %llu\n", r, (unsigned long long)(now() - start));
        start = now();
        for (int i = 0; i < count; ++i) {
            int alias = dup(kept);
            check(alias >= 0 && close(alias) == 0, "dup close");
        }
        printf("DUP_CLOSE_ROUND %d %llu\n", r, (unsigned long long)(now() - start));
    }
    check(close(kept) == 0, "kept close");
    close(block[1]);
    for (int i = 0; i < workers; ++i) join(kids[i]);
    puts("CLOSE_OK");
    return 0;
}
