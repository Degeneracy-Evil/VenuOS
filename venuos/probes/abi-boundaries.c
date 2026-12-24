// Run as root in a disposable guest. Exercise the kernel ABI directly, even
// when a libc wrapper implements a different contract or omits the syscall.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) { \
    fprintf(stderr, "line %d, %s failed, errno %d\n", __LINE__, #test, errno); \
    return 1; } } while (0)
#define EXPECT(call, err) do { errno = 0; CHECK((call) == -1 && errno == (err)); } while (0)

int main(void) {
    char path[] = "/tmp/link-XXXXXX";
    int fd = mkstemp(path);
    CHECK(fd >= 0 && close(fd) == 0 && unlink(path) == 0);
    CHECK(symlink("abc", path) == 0);
    char b[4] = {0};
    EXPECT(syscall(SYS_readlinkat, AT_FDCWD, path, b, 0), EINVAL);
    EXPECT(syscall(SYS_readlinkat, AT_FDCWD, path, NULL, 1), EFAULT);
    CHECK(syscall(SYS_readlinkat, AT_FDCWD, path, b, 2) == 2 && !strcmp(b, "ab"));
    errno = 0;
    ssize_t n = readlinkat(AT_FDCWD, path, b, 0);
    printf("raw readlinkat(size=0) EINVAL, libc returned %zd (errno %d)\n", n, errno);
    CHECK(!unlink(path));

    long page = sysconf(_SC_PAGESIZE);
    CHECK(page > 0);
    char *p = mmap(NULL, 3 * page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(p != MAP_FAILED);
    p[0] = 1;
    unsigned char vec[3];
    CHECK(!munmap(p + page, page));
    CHECK(!syscall(SYS_mincore, p, page, vec) && (vec[0] & 1));
    EXPECT(syscall(SYS_mincore, p, 3 * page, vec), ENOMEM);
    EXPECT(syscall(SYS_mincore, p, page, NULL), EFAULT);
    EXPECT(syscall(SYS_msync, p, 3 * page, MS_SYNC), ENOMEM);
    EXPECT(syscall(SYS_msync, p + 1, page, MS_SYNC), EINVAL);
    CHECK(!munmap(p, 3 * page));

    struct sched_param param = { .sched_priority = -1 };
    CHECK(syscall(SYS_sched_getscheduler, 0) == SCHED_OTHER);
    CHECK(!syscall(SYS_sched_getparam, 0, &param) && param.sched_priority == 0);
    gid_t groups[33];
    for (size_t i = 0; i < 33; i++) groups[i] = i;
    EXPECT(syscall(SYS_setgroups, 65537, groups), EINVAL);
    EXPECT(syscall(SYS_setgroups, 1, NULL), EFAULT);
    CHECK(!syscall(SYS_setgroups, 33, groups));
    CHECK(syscall(SYS_getgroups, 0, NULL) == 33);
    puts("abi-boundaries OK");
    return 0;
}
