/* Reuse the exact resident no-op and permission-change timing loops. */
#define main original_cpu_mm_main
#include "probe.c"
#undef main
#include <signal.h>

static void semantics(void)
{
    long ps = sysconf(_SC_PAGESIZE);
    require(ps > 0, "page size");
    size_t page = (size_t)ps;
    unsigned char *p = area(3 * page, PROT_READ | PROT_WRITE);
    p[0] = 17;
    p[2 * page] = 43;
    release(p + page, page);
    errno = 0;
    require(mprotect(p, 3 * page, PROT_READ | PROT_WRITE) == -1 && errno == ENOMEM,
            "unchanged permissions across a hole report ENOMEM");
    require(p[0] == 17 && p[2 * page] == 43, "mapped contents across hole");
    if (mprotect(p, page, PROT_READ) || mprotect(p, page, PROT_READ)) die("protect R");
    pid_t child = fork();
    if (child < 0) die("fork read-only");
    if (child == 0) {
        *(volatile unsigned char *)p = 91;
        _exit(0);
    }
    int status;
    require(waitpid(child, &status, 0) == child && WIFSIGNALED(status) &&
            WTERMSIG(status) == SIGSEGV, "read-only mapping enforces write denial");
    if (mprotect(p, page, PROT_READ | PROT_WRITE)) die("restore RW");
    child = fork();
    if (child < 0) die("fork COW");
    if (child == 0) {
        if (mprotect(p, page, PROT_READ | PROT_WRITE)) _exit(1);
        if (p[0] != 17) _exit(2);
        *(volatile unsigned char *)p = 91;
        _exit(*(volatile unsigned char *)p == 91 ? 0 : 3);
    }
    require(waitpid(child, &status, 0) == child && WIFEXITED(status) &&
            WEXITSTATUS(status) == 0 && p[0] == 17 && p[2 * page] == 43,
            "same-permission mprotect preserves private COW isolation");
    release(p, page);
    release(p + 2 * page, page);
    puts("MPROTECT_SEMANTICS_PASS contents permissions hole private_cow");
}

int main(int argc, char **argv)
{
    require(argc == 2, "usage: mprotect-probe SAMPLE");
    sample = number(argv[1]);
    scale = 4;
    setvbuf(stdout, NULL, _IOLBF, 0);
    pin(0);
    protect_one(16 * MIB, 4, "protect_resident_16m", 0);
    protect_one(16 * MIB, 128, "protect_noop_16m", 1);
    semantics();
    require(sched_getcpu() == 0, "final CPU placement");
    return 0;
}
