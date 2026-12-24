// Build with target musl-gcc -static -O2. Run in a disposable guest.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    dprintf(2, "FAIL line %d %s errno=%d\n", __LINE__, #expr, errno); \
    _exit(1); } } while (0)

int main(void)
{
    int gate[2];
    CHECK(!pipe(gate));
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        char ch;
        CHECK(read(gate[0], &ch, 1) == 1);
        static volatile char pages[256 * 4096];
        for (size_t n = 0; n < sizeof(pages); n += 4096)
            pages[n] = ch;
        _exit(42);
    }

    int fd = syscall(SYS_pidfd_open, child, O_NONBLOCK);
    CHECK(fd >= 0);
    siginfo_t info = {.si_pid = 123};
    struct rusage peek, reaped;
    const int by_pidfd = 3;
    CHECK(syscall(SYS_waitid, by_pidfd, fd, &info, WEXITED, NULL) == -1 && errno == EAGAIN);
    CHECK(!syscall(SYS_waitid, by_pidfd, fd, &info, WEXITED | WNOHANG, NULL));
    CHECK(info.si_pid == 0 && info.si_signo == 0);
    CHECK(!fcntl(fd, F_SETFL, 0));
    CHECK(write(gate[1], "x", 1) == 1);
    memset(&peek, 0xff, sizeof(peek));
    CHECK(!syscall(SYS_waitid, by_pidfd, fd, &info, WEXITED | WNOWAIT, &peek));
    CHECK(info.si_pid == child && info.si_status == 42 && info.si_code == CLD_EXITED);
    CHECK(peek.ru_minflt > 0 && peek.ru_maxrss > 0);

    char path[64], stat[1024] = {0};
    snprintf(path, sizeof(path), "/proc/%d/stat", child);
    int proc = open(path, O_RDONLY);
    CHECK(proc >= 0 && read(proc, stat, sizeof(stat)-1) > 0);
    CHECK(strstr(stat, ") Z "));
    CHECK(!close(proc));
    memset(&reaped, 0, sizeof(reaped));
    CHECK(!syscall(SYS_waitid, by_pidfd, fd, &info, WEXITED, &reaped));
    CHECK(peek.ru_minflt == reaped.ru_minflt && peek.ru_maxrss == reaped.ru_maxrss);
    CHECK(syscall(SYS_waitid, by_pidfd, fd, &info, WEXITED, NULL) == -1 && errno == ECHILD);
    CHECK(open(path, O_RDONLY) == -1 && errno == ENOENT);
    puts("PASS pidfd wait, WNOHANG, WNOWAIT, zombie visibility and rusage");
    return 0;
}
