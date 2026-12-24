#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) { perror(#x); return 1; } } while (0)

static int locked(void *p, size_t page) {
    return msync(p, page, MS_INVALIDATE) < 0 && errno == EBUSY;
}

int main(void) {
    size_t page = sysconf(_SC_PAGESIZE);
    int anon = MAP_PRIVATE | MAP_ANONYMOUS;
    char *a = mmap(NULL, page, PROT_NONE, anon, -1, 0);
    CHECK(a != MAP_FAILED);
    FILE *f = fopen("/proc/self/maps", "r");
    char line[512];
    unsigned long lo, hi;
    int found = 0;
    CHECK(f);
    while (fgets(line, sizeof line, f))
        if (sscanf(line, "%lx-%lx", &lo, &hi) == 2 && (unsigned long)a >= lo && (unsigned long)a < hi) {
            printf("map %lx %s", (unsigned long)a, line);
            found++;
        }
    fclose(f);
    CHECK(found == 1);
    CHECK(!mlockall(MCL_FUTURE | MCL_ONFAULT));
    char *b = mmap(NULL, page * 2, PROT_READ | PROT_WRITE, anon, -1, 0);
    CHECK(b != MAP_FAILED && locked(b, page) && !locked(a, page));
    b[0] = 1;
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        char *c = mmap(NULL, page, PROT_READ, anon, -1, 0);
        _exit(c == MAP_FAILED || locked(b, page) || locked(c, page));
    }
    int status;
    CHECK(waitpid(pid, &status, 0) == pid && status == 0);
    CHECK(locked(b, page));
    CHECK(!munlockall() && !locked(b, page));
    CHECK(!mlock(b + 3, page));
    CHECK(locked(b, page) && locked(b + page, page));
    CHECK(!munlock(b + page, page) && !locked(b + page, page) && locked(b, page));
    CHECK(!munlockall());
    puts("vm-lock OK");
    return 0;
}
