// Build with the target musl-gcc -static -O2. Run as a guest process.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

static char read_state(const char *path, pid_t pid)
{
    char buf[1024];
    int fd = open(path, O_RDONLY);
    if (fd < 0)
        return 0;
    ssize_t n = read(fd, buf, sizeof(buf) - 1);
    int saved = errno;
    close(fd);
    errno = saved;
    if (n <= 0)
        return 0;
    buf[n] = 0;
    char *end = strrchr(buf, ')');
    if (atoi(buf) != pid || !end || end + 2 >= buf + n || end[1] != ' ')
        return 0;
    return end[2];
}

int main(void)
{
    unsigned gaps = 0;
    for (int i = 0; i < 64; i++) {
        pid_t child = fork();
        if (child < 0)
            return 2;
        if (child == 0) {
            // Leave a nontrivial MM for exit to release before notification.
            size_t len = (512 + 17 * (i % 8)) * 4096;
            volatile char *p = mmap(NULL, len, PROT_READ | PROT_WRITE,
                                    MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
            if (p == MAP_FAILED || madvise((void *)p, len, MADV_NOHUGEPAGE))
                _exit(2);
            for (size_t j = 0; j < len; j += 4096)
                p[j] = 1;
            _exit(0);
        }
        char path[64];
        snprintf(path, sizeof(path), "/proc/%d/stat", child);
        int seen = 0;
        for (int n = 0; n < 1024; n++) {
            char state = read_state(path, child);
            if (state == 'Z') {
                seen = 1;
                break;
            }
            if (!state && ++gaps <= 3)
                fprintf(stderr, "stat gap before wait pid=%d errno=%d\n", child, errno);
            sched_yield();
        }
        int status;
        if (waitpid(child, &status, 0) != child || status || !seen)
            return 3;
        errno = 0;
        if (read_state(path, child) || errno != ENOENT)
            return 4;
    }
    printf("PROC EXIT %s children=64 gaps=%u\n", gaps ? "FAIL" : "PASS", gaps);
    return gaps != 0;
}
