#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { dprintf(2, "FAIL %d %s errno=%d\n", __LINE__, #expr, errno); _exit(1); } } while (0)
#define WINDOW(p, size, prot, index) syscall(SYS_remap_file_pages, p, size, prot, index, 0UL)
int main(void)
{
    long n = sysconf(_SC_PAGESIZE);
    int fd = open("/tmp/window", O_CREAT | O_RDWR | O_EXCL, 0600);
    CHECK(fd >= 0 && ftruncate(fd, 4*n) == 0);
    volatile char *a = mmap(NULL, 4*n, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    volatile char *b = mmap(NULL, n, PROT_READ, MAP_PRIVATE, fd, 0);
    CHECK(a != MAP_FAILED && b != MAP_FAILED);
    CHECK(unlink("/tmp/window") == 0 && close(fd) == 0);
    for (int i = 0; i < 4; i++) a[i*n] = 'A'+i;
    CHECK(WINDOW(a+n, n, 0, 3) == 0 && a[n] == 'D');
    a[n] = (char)224;
    CHECK((unsigned char)a[3*n] == 224);
    a[n] = 'z';
    CHECK(a[3*n] == 'z' && a[2*n] == 'C');
    CHECK(WINDOW(a, 3*n, 0, 0) == 0 && a[n] == 'B');
    CHECK(WINDOW(b, n, 0, 0) == -1 && errno == EINVAL);
    CHECK(WINDOW(a, n, 1, 0) == -1 && errno == EINVAL);
    CHECK(WINDOW(a, n, 0, ~0UL) == -1 && errno == EINVAL);
    CHECK(mprotect((void *)(a+n), n, PROT_READ) == 0);
    CHECK(WINDOW(a, 2*n, 0, 2) == -1 && errno == EINVAL);
    CHECK(a[0] == 'A' && a[n] == 'B' && a[3*n] == 'z');
    puts("PASS shared file window aliases, fragments and failed remap rollback");
    return 0;
}
