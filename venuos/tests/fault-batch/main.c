#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <unistd.h>

static size_t page_size;
#define PAGE page_size
#define WINDOW (8 * PAGE)
#define CHECK(condition) do { if (!(condition)) { \
    fprintf(stderr, "FAULT_BATCH_FAILED line=%d errno=%d %s\n", __LINE__, errno, #condition); \
    exit(1); } } while (0)

static void exit_child(int code)
{
    syscall(SYS_exit, code);
    abort();
}

static void reap(pid_t child, int signal_number)
{
    int status = 0;
    CHECK(child > 0);
    CHECK(waitpid(child, &status, 0) == child);
    if (signal_number)
        CHECK(WIFSIGNALED(status) && WTERMSIG(status) == signal_number);
    else
        CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

static pid_t copy_process(int use_clone3)
{
    if (!use_clone3)
        return syscall(SYS_clone, SIGCHLD, 0, 0, 0, 0);
    struct {
        uint64_t flags, pidfd, child_tid, parent_tid, exit_signal;
        uint64_t stack, stack_size, tls, set_tid, set_tid_size, cgroup;
    } args = { .exit_signal = SIGCHLD };
    return syscall(SYS_clone3, &args, sizeof(args));
}

static void expect_bus(volatile unsigned char *address)
{
    pid_t child = copy_process(0);
    if (child == 0) {
        volatile unsigned char value = *address;
        (void)value;
        exit_child(77);
    }
    reap(child, SIGBUS);
}

static unsigned char *reserve_window(void **reservation)
{
    *reservation = (void *)syscall(SYS_mmap, 0, WINDOW * 2, PROT_NONE,
                                  MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(*reservation != MAP_FAILED);
    return (unsigned char *)(((uintptr_t)*reservation + WINDOW - 1) & ~(WINDOW - 1));
}

int main(int argc, char **argv)
{
    long page_bytes = sysconf(_SC_PAGESIZE);
    CHECK(page_bytes > 0);
    page_size = (size_t)page_bytes;
    CHECK(page_size <= SIZE_MAX / 16 && (page_size & (page_size - 1)) == 0);
    if (argc == 2 && strcmp(argv[1], "--exec-child") == 0) {
        puts("FAULT_BATCH_EXEC_PASSED");
        CHECK(fflush(stdout) == 0);
        syscall(SYS_exit_group, 0);
        return 1;
    }
    char path[] = "/tmp/venuos-fault-batch-XXXXXX";
    int fd = mkstemp(path);
    CHECK(fd >= 0);
    CHECK(syscall(SYS_ftruncate, fd, PAGE * 3 + 17) == 0);
    unsigned char buffer[PAGE];
    for (unsigned int page = 0; page < 4; ++page) {
        memset(buffer, 0x41 + page, sizeof(buffer));
        size_t length = page == 3 ? 17 : PAGE;
        CHECK(pwrite(fd, buffer, length, PAGE * page) == (ssize_t)length);
    }
    CHECK(syscall(SYS_fsync, fd) == 0);
    CHECK(syscall(SYS_fdatasync, fd) == 0);
    CHECK(syscall(SYS_pread64, fd, buffer, PAGE, PAGE * 2) == (long)PAGE);
    for (size_t index = 0; index < PAGE; ++index)
        CHECK(buffer[index] == 0x43);
    CHECK(syscall(SYS_lseek, fd, PAGE * 2 - 8, SEEK_SET) == (long)(PAGE * 2 - 8));
    CHECK(syscall(SYS_read, fd, buffer, 16) == 16);
    for (size_t index = 0; index < 16; ++index)
        CHECK(buffer[index] == (index < 8 ? 0x42 : 0x43));
    struct iovec vectors[] = {{buffer, 8}, {buffer + 8, 9}};
    CHECK(syscall(SYS_lseek, fd, PAGE * 3 - 8, SEEK_SET) == (long)(PAGE * 3 - 8));
    CHECK(syscall(SYS_readv, fd, vectors, 2) == 17);
    for (size_t index = 0; index < 17; ++index)
        CHECK(buffer[index] == (index < 8 ? 0x43 : 0x44));
    CHECK(syscall(SYS_preadv, fd, vectors, 2, PAGE * 2 - 8, 0) == 17);
    for (size_t index = 0; index < 17; ++index)
        CHECK(buffer[index] == (index < 8 ? 0x42 : 0x43));
    CHECK(syscall(SYS_preadv2, fd, vectors, 2, PAGE * 3 - 8, 0, 0) == 17);
    for (size_t index = 0; index < 17; ++index)
        CHECK(buffer[index] == (index < 8 ? 0x43 : 0x44));
    void *reservation, *destination_reservation;
    unsigned char *mapped = reserve_window(&reservation);
    unsigned char *destination = reserve_window(&destination_reservation);
    CHECK((void *)syscall(SYS_mmap, mapped, PAGE * 4, PROT_READ,
                         MAP_FIXED | MAP_PRIVATE, fd, 0) == mapped);
    for (unsigned int page = 0; page < 4; ++page)
        CHECK(mapped[PAGE * page] == 0x41 + page);
    CHECK(mapped[PAGE * 3 + 16] == 0x44);
    CHECK(mapped[PAGE * 3 + 17] == 0 && mapped[PAGE * 4 - 1] == 0);
    unsigned char resident[4] = {0};
    CHECK(syscall(SYS_mincore, mapped, PAGE * 4, resident) == 0);
    for (unsigned int page = 0; page < 4; ++page)
        CHECK(resident[page] & 1);
    CHECK(syscall(SYS_mprotect, mapped, PAGE * 4, PROT_READ | PROT_WRITE) == 0);
    mapped[0] = 0x51;
    for (int use_clone3 = 0; use_clone3 < 2; ++use_clone3) {
        pid_t child = copy_process(use_clone3);
        if (child == 0) {
            CHECK(mapped[0] == 0x51 && mapped[PAGE] == 0x42);
            mapped[0] = 0x61;
            mapped[PAGE] = 0x62;
            exit_child(0);
        }
        // Some host containers filter clone3; target runs never pass this option.
        if (child < 0 && use_clone3 && errno == ENOSYS && argc == 2 &&
            strcmp(argv[1], "--host-no-clone3") == 0) {
            puts("HOST_CLONE3_FILTERED");
            continue;
        }
        reap(child, 0);
        CHECK(mapped[0] == 0x51 && mapped[PAGE] == 0x42);
    }
    CHECK(syscall(SYS_mprotect, mapped, PAGE * 4, PROT_READ) == 0);
    CHECK(syscall(SYS_madvise, mapped, PAGE * 3, MADV_DONTNEED) == 0);
    CHECK(mapped[0] == 0x41 && mapped[PAGE] == 0x42);
    CHECK((void *)syscall(SYS_mremap, mapped, PAGE * 4, PAGE * 4,
                         MREMAP_MAYMOVE | MREMAP_FIXED, destination) == destination);
    mapped = destination;
    CHECK(mapped[0] == 0x41 && mapped[PAGE * 2] == 0x43);
    CHECK(syscall(SYS_truncate, path, PAGE) == 0);
    expect_bus(mapped + PAGE);
    CHECK(mapped[0] == 0x41);
    CHECK(syscall(SYS_ftruncate, fd, PAGE * 3) == 0);
    memset(buffer, 0x71, sizeof(buffer));
    CHECK(pwrite(fd, buffer, PAGE, PAGE) == (ssize_t)PAGE);
    CHECK(mapped[PAGE] == 0x71 && mapped[PAGE * 2] == 0);
    for (int use_execveat = 0; use_execveat < 2; ++use_execveat) {
        pid_t child = copy_process(0);
        if (child == 0) {
            char *arguments[] = { argv[0], "--exec-child", NULL };
            char *environment[] = { NULL };
            if (use_execveat)
                syscall(SYS_execveat, AT_FDCWD, argv[0], arguments, environment, 0);
            else
                syscall(SYS_execve, argv[0], arguments, environment);
            exit_child(78);
        }
        reap(child, 0);
    }
    CHECK(syscall(SYS_ftruncate, fd, 0) == 0);
    expect_bus(mapped);
    CHECK(syscall(SYS_munmap, reservation, WINDOW * 2) == 0);
    CHECK(syscall(SYS_munmap, destination_reservation, WINDOW * 2) == 0);
    CHECK(close(fd) == 0 && unlink(path) == 0);
    puts("FAULT_BATCH_PASSED");
    return 0;
}
