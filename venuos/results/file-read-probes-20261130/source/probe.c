/* File-cache versus page-table first-read diagnostics, same bytes per ISA. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#define LENGTH (16UL * 1024 * 1024)
#define CHUNK (1024UL * 1024)
#define STEP 4096UL
static unsigned sample;
static long page_size;
static unsigned char buffer[CHUNK];
static unsigned char residency[LENGTH / STEP];
static volatile uint64_t sink;
static int profiling;
static const char *selected;

static void require(int ok, const char *message) {
    if (!ok) { fprintf(stderr, "MICRO_FAIL %s: %s\n", message, strerror(errno)); exit(1); }
}
static uint64_t now(void) {
    struct timespec t;
    require(clock_gettime(CLOCK_MONOTONIC, &t) == 0, "clock");
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + (uint64_t)t.tv_nsec;
}
static uint64_t read_slots(const void *p, size_t step) {
    uint64_t sum = 0;
    for (size_t i = 0; i < LENGTH; i += step)
        sum += *(const volatile uint64_t *)((const char *)p + i);
    return sum;
}
static uint64_t expected(size_t step) {
    return UINT64_C(0x5a5a5a5a5a5a5a5a) * (LENGTH / step);
}
static void emit(const char *variant, const char *stage, uint64_t ns,
                 uint64_t ops, uint64_t check) {
    require(ns > 0 && ops > 0, "positive measurement");
    printf("MICRO_RESULT {\"case\":\"%s_%s\",\"sample\":%u,\"ns\":%" PRIu64
           ",\"operations\":%" PRIu64 ",\"bytes\":%lu,\"check\":\"%016" PRIx64 "\"}\n",
           variant, stage, sample, ns, ops, LENGTH, check);
}
static void cached(const char *variant, const char *stage, void *p) {
    require(mincore(p, LENGTH, residency) == 0, "mincore");
    unsigned total = (unsigned)(LENGTH / (size_t)page_size), resident = 0;
    for (unsigned i = 0; i < total; ++i) resident += residency[i] & 1;
    printf("MICRO_CACHE {\"variant\":\"%s\",\"stage\":\"%s\",\"resident\":%u,\"total\":%u}\n",
           variant, stage, resident, total);
}
static void profile_start(const char *name, int fd) {
    struct stat st; char command[128];
    require(fstat(fd, &st) == 0, "fstat");
    int n = snprintf(command, sizeof(command), "2 %ju %ju\n",
                     (uintmax_t)st.st_dev, (uintmax_t)st.st_ino);
    require(n > 0 && (size_t)n < sizeof(command), "profile command");
    printf("MICRO_PROFILE_BEGIN %s\n", name);
    int control = open("/sys/kernel/debug/tracing/fault_metrics_window", O_WRONLY);
    require(control >= 0, "open profile control");
    require(write(control, command, (size_t)n) == n, "start profile");
    require(close(control) == 0, "close profile control");
}
static void profile_report(const char *name) {
    struct timespec delay = {.tv_sec = 3};
    while (nanosleep(&delay, &delay) != 0) require(errno == EINTR, "wait profile expiry");
    int fd = open("/sys/kernel/debug/tracing/fault_metrics_report", O_RDONLY);
    require(fd >= 0, "open profile report");
    printf("MICRO_PROFILE_REPORT %s\n", name);
    ssize_t n;
    while ((n = read(fd, buffer, sizeof(buffer))) > 0)
        require(fwrite(buffer, 1, (size_t)n, stdout) == (size_t)n, "print report");
    require(n == 0 && close(fd) == 0, "read profile report");
    printf("MICRO_PROFILE_END %s\n", name);
}
static void *map_file(int fd, int prot, int flags) {
    void *p = mmap(NULL, LENGTH, prot, flags, fd, 0);
    require(p != MAP_FAILED, "file mmap"); return p;
}
static void warm_file(int fd) {
    for (size_t i = 0; i < LENGTH; i += CHUNK)
        require(pread(fd, buffer, CHUNK, (off_t)i) == (ssize_t)CHUNK, "warm pread");
    for (size_t i = 0; i < CHUNK; ++i) require(buffer[i] == 0x5a, "pread bytes");
}
static void variant(int fd, const char *name, int prot, int flags, size_t step) {
    if (profiling && strcmp(selected, name)) return;
    /* Each condition gets identical explicit pread warming immediately before mmap. */
    warm_file(fd);
    uint64_t t = now(); void *p = map_file(fd, prot, flags); uint64_t ns = now() - t;
    emit(name, "map", ns, 1, 0);
    cached(name, "before", p);
    if (profiling) profile_start(name, fd);
    printf("MICRO_BEGIN %s_first\n", name);
    t = now(); uint64_t value = read_slots(p, step); ns = now() - t;
    require(value == expected(step), "first-read contents"); sink = value;
    emit(name, "first", ns, LENGTH / step, value);
    /* Keep all reporting and the second pass outside the active profile window. */
    if (profiling) profile_report(name);
    cached(name, "after", p);
    printf("MICRO_BEGIN %s_hot\n", name);
    t = now(); value = read_slots(p, step); ns = now() - t;
    require(value == expected(step), "second-read contents"); sink = value;
    emit(name, "hot", ns, LENGTH / step, value);
    t = now(); require(munmap(p, LENGTH) == 0, "unmap"); ns = now() - t;
    emit(name, "unmap", ns, 1, 0);
}
int main(int argc, char **argv) {
    require(argc == 2 || argc == 3, "usage: probe SAMPLE [PROFILE_VARIANT]");
    char *end; unsigned long parsed = strtoul(argv[1], &end, 10);
    require(*argv[1] && !*end && parsed > 0 && parsed <= 100, "sample"); sample = (unsigned)parsed;
    profiling = argc == 3; selected = profiling ? argv[2] : "";
    require(!profiling || !strcmp(selected, "private_rw") || !strcmp(selected, "private_ro"), "profile variant");
    setvbuf(stdout, NULL, _IOLBF, 0);
    cpu_set_t cpus; CPU_ZERO(&cpus); CPU_SET(0, &cpus);
    require(sched_setaffinity(0, sizeof(cpus), &cpus) == 0 && sched_getcpu() == 0, "pin CPU 0");
    page_size = sysconf(_SC_PAGESIZE);
    require(page_size >= (long)STEP && LENGTH % (size_t)page_size == 0, "page size");
    printf("MICRO_META {\"page_size\":%ld,\"stride\":%lu,\"sample\":%u,\"cpu\":0,\"profiling\":%d}\n",
           page_size, STEP, sample, profiling);
    memset(buffer, 0x5a, sizeof(buffer)); memset(residency, 0, sizeof(residency));
    /* Exercise the timed reader and checksum before any diagnostic window. */
    void *warm = mmap(NULL, LENGTH, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    require(warm != MAP_FAILED, "warm reader map"); memset(warm, 0x5a, LENGTH);
    require(read_slots(warm, STEP) == expected(STEP), "warm reader");
    require(munmap(warm, LENGTH) == 0, "warm reader unmap");
    int fd = open("/venuos-file-read.data", O_CREAT | O_TRUNC | O_RDWR, 0600);
    require(fd >= 0, "create data file");
    for (size_t i = 0; i < LENGTH; i += CHUNK)
        require(pwrite(fd, buffer, CHUNK, (off_t)i) == (ssize_t)CHUNK, "write data");
    require(fsync(fd) == 0, "fsync data"); warm_file(fd);
    if (!profiling) {
        uint64_t t = now(); warm_file(fd); uint64_t ns = now() - t;
        emit("pread", "hot", ns, LENGTH, 0x5a);
    }
    variant(fd, "private_rw", PROT_READ | PROT_WRITE, MAP_PRIVATE, STEP);
    variant(fd, "private_ro", PROT_READ, MAP_PRIVATE, STEP);
    variant(fd, "shared_ro", PROT_READ, MAP_SHARED, STEP);
    variant(fd, "private_rw_sparse", PROT_READ | PROT_WRITE, MAP_PRIVATE, 128 * 1024);
    variant(fd, "private_ro_sparse", PROT_READ, MAP_PRIVATE, 128 * 1024);
    if (!profiling) {
        /* A second live mapping reuses resident provider/page-object state. */
        void *anchor = map_file(fd, PROT_READ | PROT_WRITE, MAP_PRIVATE);
        require(read_slots(anchor, STEP) == expected(STEP), "anchor contents");
        variant(fd, "private_rw_alias", PROT_READ | PROT_WRITE, MAP_PRIVATE, STEP);
        require(munmap(anchor, LENGTH) == 0, "anchor unmap");
        /* Re-create PTEs without a live provider anchor. */
        variant(fd, "private_rw_remap", PROT_READ | PROT_WRITE, MAP_PRIVATE, STEP);
    }
    require(close(fd) == 0 && unlink("/venuos-file-read.data") == 0, "file cleanup");
    puts("MICRO_ALL_PASSED"); return 0;
}
