// Exercise dnotify from a temporary directory. Block delivery so si_fd and
// unexpected notifications can be checked without a racy signal handler.
#define _GNU_SOURCE
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>

static sigset_t mask;
static void event(int fd)
{
    siginfo_t info;
    struct timespec now = {0};
    int sig = sigtimedwait(&mask, &info, &now);
    if (fd < 0) {
        assert(sig == -1 && errno == EAGAIN);
    } else {
        assert(sig == SIGRTMIN && info.si_fd == fd && info.si_code == POLL_MSG);
    }
}

int main(void)
{
    char tmp[] = "/tmp/dnotify-XXXXXX";
    assert(mkdtemp(tmp) && !chdir(tmp));
    sigemptyset(&mask);
    sigaddset(&mask, SIGRTMIN);
    assert(!sigprocmask(SIG_BLOCK, &mask, NULL));
    int dir = open(".", O_DIRECTORY | O_RDONLY);
    int copy = dup(dir);
    assert(dir >= 0 && copy >= 0);
    assert(fcntl(dir, F_SETSIG, 1000) == -1 && errno == EINVAL);
    assert(!fcntl(dir, F_SETSIG, SIGRTMIN));
    assert(fcntl(copy, F_GETSIG) == SIGRTMIN);
    assert(!fcntl(dir, F_NOTIFY, DN_CREATE));
    assert(!mkdir("sub", 0700));
    event(dir);
    int f = open("f", O_RDWR | O_CREAT | O_EXCL, 0600);
    assert(f >= 0);
    event(-1);
    assert(fcntl(f, F_NOTIFY, DN_ACCESS) == -1 && errno == ENOTDIR);
    assert(!fcntl(dir, F_NOTIFY, DN_MODIFY | DN_MULTISHOT));
    assert(!fcntl(dir, F_NOTIFY, DN_ACCESS | DN_ATTRIB | DN_DELETE));
    assert(write(f, "x", 1) == 1);
    event(dir);
    char ch;
    assert(!lseek(f, 0, SEEK_SET) && read(f, &ch, 1) == 1);
    event(dir);
    assert(!chmod("f", 0400));
    event(dir);
    assert(!close(f) && !unlink("f"));
    event(dir);
    assert(!fcntl(dir, F_NOTIFY, 0));
    assert(!rmdir("sub"));
    event(-1);
    assert(!fcntl(dir, F_NOTIFY, DN_CREATE | DN_MULTISHOT));
    assert(!close(copy) && !mkdir("again", 0700));
    event(-1);
    assert(!close(dir) && !rmdir("again") && !chdir("/") && !rmdir(tmp));
    puts("dnotify OK");
    return 0;
}
