#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

static void check(int ok, const char *name) {
    if (!ok) { perror(name); exit(2); }
}
static uint64_t now(void) {
    struct timespec ts;
    check(clock_gettime(CLOCK_MONOTONIC, &ts) == 0, "clock");
    return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}
int main(void) {
    const char *names[] = {"leaf", "a/b/c/d/e/f/g/leaf", "a/b/link/g/leaf"};
    struct stat expected, st;
    check(mkdir("/walk-probe", 0755) == 0 && chdir("/walk-probe") == 0, "cwd");
    int root = open(".", O_DIRECTORY | O_RDONLY);
    check(root >= 0, "root");
    const char *parts[] = {"a", "b", "c", "d", "e", "f", "g"};
    for (int i=0; i<7; i++) {
        check(mkdir(parts[i], 0755) == 0 && chdir(parts[i]) == 0, "directory");
    }
    int fd = open("leaf", O_RDWR | O_CREAT | O_EXCL, 0644);
    check(fd >= 0 && write(fd, "data", 4) == 4 && fstat(fd, &expected) == 0 && close(fd) == 0, "leaf");
    check(fchdir(root) == 0, "root cwd");
    check(linkat(root, names[1], root, names[0], 0) == 0, "linkat");
    check(symlinkat("c/d/e/f", root, "a/b/link") == 0, "relative link");
    check(symlinkat("cycle", root, "cycle") == 0, "cycle link");
    check(fstatat(root, "cycle", &st, 0) == -1 && errno == ELOOP, "ELOOP");
    check(fstatat(root, "a/b/link", &st, AT_SYMLINK_NOFOLLOW) == 0 && S_ISLNK(st.st_mode), "no follow");
    errno = 0;
    int rc = fstatat(root, "leaf/", &st, 0);
    int trailing_errno = errno;
    printf("TRAILING_SLASH rc=%d errno=%d expected_errno=%d\n", rc, trailing_errno, ENOTDIR);
    check(rc == -1 && trailing_errno == ENOTDIR, "ENOTDIR");
    check(chdir("/") == 0, "independent cwd");
    for (int round=0; round<5; round++) {
        for (int i=0; i<3; i++) {
            int k = (i+round)%3;
            uint64_t start = now();
            for (int rep=0; rep<2048; rep++) {
                check(fstatat(root, names[k], &st, 0) == 0 && st.st_ino == expected.st_ino && st.st_dev == expected.st_dev && st.st_size == 4, "resolved file");
            }
            printf("WALK %d %d %llu\n", k, round, (unsigned long long)(now()-start));
        }
    }
    check(close(root) == 0, "closed");
    puts("WALK_OK");
    return 0;
}
