// Destructive OOM test for a disposable, single-purpose 128-512 MiB guest only.
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/sysinfo.h>
#include <sys/wait.h>
#include <unistd.h>

static void fill(size_t bytes)
{
    unsigned char *mem = mmap(NULL, bytes, PROT_READ | PROT_WRITE,
                              MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    if (mem == MAP_FAILED)
        _exit(2);
    madvise(mem, bytes, MADV_HUGEPAGE);
    unsigned char page[4096];
    unsigned state = 17;
    for (size_t i = 0; i < sizeof(page); i++) {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        page[i] = state;
    }
    for (size_t i = 0; i < bytes; i += sizeof(page))
        memcpy(mem + i, page, sizeof(page));
    _exit(*(volatile unsigned char *)mem != page[0]);
}

// The two separate quotas together can exceed the allocatable frames.
// A refused page must not leave behind either an extent or a longer inode.
static int fill_mounts(void)
{
    char path[2][40] = {"/tmp/p-XXXXXX", "/dev/shm/p-XXXXXX"};
    int fd[2] = {mkstemp(path[0]), mkstemp(path[1])};
    int result = 0;
    static char block[4096];
    for (int i = 0; i < 2; i++) {
        struct statfs fs;
        if (fd[i] < 0 || fstatfs(fd[i], &fs) || fs.f_bsize != sizeof(block)) {
            result = 1;
            break;
        }
        size_t n = 0;
        while (n <= fs.f_blocks && write(fd[i], block, sizeof(block)) == sizeof(block))
            n++;
        int err = errno;
        struct stat st;
        if (n > fs.f_blocks || err != ENOSPC || fstat(fd[i], &st) ||
            st.st_size != (off_t)n * 4096 || st.st_blocks != (blkcnt_t)n * 8)
            result = 1;
        printf("%s pages=%zu errno=%d\n", path[i], n, err);
    }
    for (int i = 0; i < 2; i++) {
        if (fd[i] >= 0) {
            if (close(fd[i]))
                result = 1;
            if (unlink(path[i]))
                result = 1;
        }
    }
    return result;
}

int main(void)
{
    struct sysinfo info;
    if (sysinfo(&info) || !info.mem_unit || !info.totalram ||
        info.totalram > (512UL << 20) / info.mem_unit) {
        puts("SKIP requires small isolated guest");
        return 77;
    }
    for (int pressure = 1; pressure >= 0; pressure--) {
        printf("starting pressure=%d parent=%d\n", pressure, getpid());
        fflush(stdout);
        pid_t pid = fork();
        if (pid == 0)
            fill((pressure ? 768UL : 16UL) << 20);
        int status;
        if (pid < 0 || waitpid(pid, &status, 0) != pid) {
            perror(pid < 0 ? "fork" : "waitpid");
            return 1;
        }
        printf("pressure=%d pid=%d status=%d\n", pressure, pid, status);
        if (pressure ? (!WIFSIGNALED(status) || WTERMSIG(status) != SIGKILL)
                     : (!WIFEXITED(status) || WEXITSTATUS(status)))
            return 1;
    }
    puts("PASS OOM, reap and allocate again");
    if (fill_mounts())
        return 1;
    puts("PASS cross-mount ENOSPC accounting");
    return 0;
}
