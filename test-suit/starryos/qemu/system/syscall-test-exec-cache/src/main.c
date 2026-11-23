#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#if defined(__riscv)
#include <sched.h>
#include <stdatomic.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#endif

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
    const size_t pages = 32;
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

#if defined(__riscv)
/* Exercise global publication with a remote executor and LOCAL migration. */
static int run_remote_publication(void)
{
    cpu_set_t original, one;
    if (sched_getaffinity(0, sizeof(original), &original))
        return 1;
    int cpus[2], count = 0;
    for (int cpu = 0; cpu < CPU_SETSIZE && count < 2; cpu++)
        if (CPU_ISSET(cpu, &original))
            cpus[count++] = cpu;
    if (count != 2)
        return 1;
    long page_size = sysconf(_SC_PAGESIZE);
    if (page_size <= 0)
        return 1;
    unsigned char *text = mmap(NULL, (size_t)page_size, PROT_READ | PROT_WRITE | PROT_EXEC,
                               MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    atomic_int *phase = mmap(NULL, (size_t)page_size, PROT_READ | PROT_WRITE,
                            MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    if (text == MAP_FAILED || phase == MAP_FAILED)
        return 1;
    atomic_init(phase, 0);
    memcpy(text, code42, sizeof(code42));
    if (syscall(SYS_riscv_flush_icache, text, text + sizeof(code42), 0))
        return 1;
    CPU_ZERO(&one);
    CPU_SET(cpus[0], &one);
    if (sched_setaffinity(0, sizeof(one), &one))
        return 1;
    pid_t child = fork();
    if (child < 0)
        return 1;
    if (child == 0) {
        CPU_ZERO(&one);
        CPU_SET(cpus[1], &one);
        if (sched_setaffinity(0, sizeof(one), &one) || ((int (*)(void))text)() != 42)
            _exit(1);
        atomic_store_explicit(phase, 1, memory_order_release);
        while (atomic_load_explicit(phase, memory_order_acquire) != 2) {}
        _exit(((int (*)(void))text)() != 99);
    }
    while (atomic_load_explicit(phase, memory_order_acquire) != 1) {}
    memcpy(text, code99, sizeof(code99));
    int failed = syscall(SYS_riscv_flush_icache, text, text + sizeof(code99), 0) != 0;
    atomic_store_explicit(phase, 2, memory_order_release);
    int status = 0;
    if (waitpid(child, &status, 0) != child || !WIFEXITED(status) || WEXITSTATUS(status))
        failed = 1;
    memcpy(text, code42, sizeof(code42));
    if (syscall(SYS_riscv_flush_icache, text, text + sizeof(code42), 1) ||
        ((int (*)(void))text)() != 42)
        failed = 1;
    CPU_ZERO(&one);
    CPU_SET(cpus[1], &one);
    if (sched_setaffinity(0, sizeof(one), &one) || ((int (*)(void))text)() != 42)
        failed = 1;
    errno = 0;
    if (syscall(SYS_riscv_flush_icache, text, text + 8, 2) != -1 || errno != EINVAL)
        failed = 1;
    if (sched_setaffinity(0, sizeof(original), &original) ||
        munmap(text, (size_t)page_size) || munmap(phase, (size_t)page_size))
        failed = 1;
    printf("riscv executable publication remote+local-migration ok=%d\n", !failed);
    return failed;
}
#endif

int main(void)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    alarm(30);
    int failed = run(MAP_SHARED);
    failed |= run(MAP_PRIVATE);
#if defined(__riscv)
    failed |= run_remote_publication();
#endif
    printf("STARRY_EXEC_CACHE_%s errno=%d\n", failed ? "FAILED" : "OK", errno);
    return failed;
}
