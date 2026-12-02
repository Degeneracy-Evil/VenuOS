#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static const size_t stride = 4096;
static char report_buffer[8192];

static void require(int condition, const char *operation) {
    if (!condition) {
        fprintf(stderr, "HOTSPOT_FAIL:%s:%s\n", operation, strerror(errno));
        exit(1);
    }
}

static uint64_t now(void) {
    struct timespec value;
    require(clock_gettime(CLOCK_MONOTONIC, &value) == 0, "clock");
    return (uint64_t)value.tv_sec * UINT64_C(1000000000) + (uint64_t)value.tv_nsec;
}

static void profile_start(const char *name) {
    printf("MICRO_PROFILE_BEGIN %s\n", name);
    int fd = open("/sys/kernel/debug/tracing/fault_metrics_window", O_WRONLY);
    require(fd >= 0, "open window");
    require(write(fd, "2\n", 2) == 2, "start window");
    require(close(fd) == 0, "close window");
}

static void profile_report(const char *name) {
    struct timespec delay = {.tv_sec = 3};
    while (nanosleep(&delay, &delay) != 0)
        require(errno == EINTR, "expire window");
    int fd = open("/sys/kernel/debug/tracing/fault_metrics_report", O_RDONLY);
    require(fd >= 0, "open report");
    printf("MICRO_PROFILE_REPORT %s\n", name);
    ssize_t bytes;
    while ((bytes = read(fd, report_buffer, sizeof(report_buffer))) > 0)
        require(fwrite(report_buffer, 1, (size_t)bytes, stdout) == (size_t)bytes, "print report");
    require(bytes == 0 && close(fd) == 0, "read report");
    printf("MICRO_PROFILE_END %s\n", name);
}

int main(int argc, char **argv) {
    setvbuf(stdout, NULL, _IONBF, 0);
    require(argc == 2, "usage: protect NAME");
    size_t length = !strcmp(argv[1], "protect_64k") ? 64 * 1024 :
                    !strcmp(argv[1], "protect_2m") ? 2 * 1024 * 1024 :
                    !strcmp(argv[1], "protect_16m") ? 16 * 1024 * 1024 : 0;
    require(length != 0, "case");
    unsigned char *area = (void *)syscall(SYS_mmap, NULL, length,
                                        PROT_READ | PROT_WRITE,
                                        MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    require(area != MAP_FAILED, "mmap");
    for (size_t i = 0; i < length; i += stride)
        area[i] = 9;
    printf("HOTSPOT_INPUT {\"case\":\"%s\",\"length\":%zu,\"operations\":8,"
           "\"address_mod_2m\":%zu,\"page_size\":%ld}\n",
           argv[1], length, (size_t)((uintptr_t)area % (2 * 1024 * 1024)),
           sysconf(_SC_PAGESIZE));
    profile_start(argv[1]);
    uint64_t start = now();
    for (unsigned cycle = 0; cycle < 4; ++cycle) {
        require(syscall(SYS_mprotect, area, length, PROT_READ) == 0, "revoke write");
        require(syscall(SYS_mprotect, area, length, PROT_READ | PROT_WRITE) == 0, "grant write");
    }
    uint64_t elapsed = now() - start;
    printf("HOTSPOT_RESULT {\"case\":\"%s\",\"stage\":\"protect\",\"ns\":%" PRIu64
           ",\"operations\":8}\n", argv[1], elapsed);
    /* Reporting and write faults stay outside the protection profile window. */
    profile_report(argv[1]);
    start = now();
    for (size_t i = 0; i < length; i += stride) {
        require(area[i] == 9, "preserved contents");
        area[i] = 11;
    }
    elapsed = now() - start;
    uint64_t check = 0;
    for (size_t i = 0; i < length; i += stride)
        check += area[i];
    require(check == 11 * length / stride, "post-write contents");
    printf("HOTSPOT_RESULT {\"case\":\"%s\",\"stage\":\"post_write\",\"ns\":%" PRIu64
           ",\"operations\":%zu,\"check\":%" PRIu64 "}\n",
           argv[1], elapsed, length / stride, check);
    require(syscall(SYS_munmap, area, length) == 0, "munmap");
    puts("HOTSPOT_ALL_PASSED");
    return 0;
}
