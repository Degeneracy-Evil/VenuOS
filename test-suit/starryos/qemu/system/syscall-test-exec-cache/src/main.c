#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#if defined(__aarch64__)
static const uint32_t code42[] = {0x52800540, 0xd65f03c0};
static const uint32_t code99[] = {0x52800c60, 0xd65f03c0};
#elif defined(__riscv)
static const uint32_t code42[] = {0x02a00513, 0x00008067};
static const uint32_t code99[] = {0x06300513, 0x00008067};
#elif defined(__x86_64__)
static const unsigned char code42[] = {0xb8, 42, 0, 0, 0, 0xc3};
static const unsigned char code99[] = {0xb8, 99, 0, 0, 0, 0xc3};
#elif defined(__loongarch__)
static const uint32_t code42[] = {0x0380a804, 0x4c000020};
static const uint32_t code99[] = {0x03818c04, 0x4c000020};
#else
#error unsupported architecture
#endif

static int run(int mapping)
{
    long page_size = sysconf(_SC_PAGESIZE);
    if (page_size <= 0)
        return 1;
    const size_t pages = 64;
    const size_t length = (size_t)page_size * pages;
    int fd = memfd_create("executable-refault", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, (off_t)length))
        return 1;
    for (size_t page = 0; page < pages; page++) {
        if (pwrite(fd, code42, sizeof(code42), (off_t)(page * page_size)) != sizeof(code42))
            return 1;
    }
    void *text = mmap(NULL, length, PROT_READ | PROT_EXEC, mapping, fd, 0);
    if (text == MAP_FAILED)
        return 1;
    /* Establish an old instruction image across several fault-around batches. */
    for (size_t page = 0; page < pages; page++) {
        volatile unsigned char byte = *((volatile unsigned char *)text + page * page_size);
        (void)byte;
    }
    __builtin___clear_cache(text, (char *)text + length);
    for (size_t page = 0; page < pages; page++) {
        if (((int (*)(void))((char *)text + page * page_size))() != 42)
            return 1;
    }
    if (munmap(text, length))
        return 1;
    /* Kernel-written bytes must be visible through every new executable leaf. */
    for (size_t page = 0; page < pages; page++) {
        off_t offset = (off_t)(page * page_size);
        if (pwrite(fd, code99, sizeof(code99), offset) != sizeof(code99))
            return 1;
        unsigned char observed[sizeof(code99)];
        if (pread(fd, observed, sizeof(observed), offset) != sizeof(observed) ||
            memcmp(observed, code99, sizeof(observed)))
            return 1;
    }
    void *next = mmap(text, length, PROT_READ | PROT_EXEC,
                     mapping | MAP_FIXED_NOREPLACE, fd, 0);
    if (next == MAP_FAILED)
        return 1;
    int failed = 0;
    for (size_t page = 0; page < pages; page++) {
        int actual = ((int (*)(void))((char *)next + page * page_size))();
        if (actual != 99) {
            printf("executable file refault page=%zu expected=99 actual=%d\n", page, actual);
            failed = 1;
        }
    }
    printf("executable file refault mapping=%d pages=%zu expected=99 ok=%d\n", mapping, pages, !failed);
    if (munmap(next, length) || close(fd))
        failed = 1;
    return failed;
}

int main(void)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    alarm(30);
    int failed = run(MAP_SHARED);
    failed |= run(MAP_PRIVATE);
    printf("STARRY_EXEC_CACHE_%s errno=%d\n", failed ? "FAILED" : "OK", errno);
    return failed;
}
