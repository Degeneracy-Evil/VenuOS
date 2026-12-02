#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { VOLUME = 1048576, WARM = 131072, ALIGN = 4096, REPEATS = 2 };
static _Alignas(ALIGN) unsigned char source[VOLUME];
static unsigned char *destination;
static _Alignas(ALIGN) unsigned char relay[32768];

struct counters { uint32_t calls, short_count, interrupted; };
struct blocks { size_t write_size, read_size; };
static const struct blocks options[] = {{64,64}, {4096,4096}, {32768,32768}, {4096,32768}, {32768,4096}};
static const char *modes[] = {"one_task", "peer_same", "peer_cross"};

static void check(int condition, const char *label) {
    if (!condition) { fprintf(stderr, "SPLIT_FAIL %s errno=%d\n", label, errno); _exit(1); }
}

static uint64_t now(void) {
    struct timespec t;
    check(!clock_gettime(CLOCK_MONOTONIC, &t), "clock");
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + t.tv_nsec;
}

/* Same singleton affinity and verified physical guest CPU as pipe-profile. */
static void pin(int cpu) {
    cpu_set_t mask;
    CPU_ZERO(&mask);
    CPU_SET(cpu, &mask);
    check(!sched_setaffinity(0, sizeof(mask), &mask), "set affinity");
    CPU_ZERO(&mask);
    check(!sched_getaffinity(0, sizeof(mask), &mask) && CPU_COUNT(&mask) == 1 && CPU_ISSET(cpu, &mask), "read affinity");
    for (int i = 0; i < 1000 && sched_getcpu() != cpu; ++i) sched_yield();
    check(sched_getcpu() == cpu, "actual CPU");
}

static void control(int writing, int fd, void *memory, size_t length) {
    unsigned char *p = memory;
    while (length) {
        ssize_t n = writing ? write(fd, p, length) : read(fd, p, length);
        if (n < 0 && errno == EINTR) continue;
        check(n > 0, "control pipe");
        p += n;
        length -= (size_t)n;
    }
}

static void event(int writing, int fd, unsigned char expected) {
    unsigned char byte = expected;
    control(writing, fd, &byte, 1);
    check(byte == expected, "phase token");
}

static void bulk(int writing, int fd, size_t start, size_t length, size_t block, struct counters *count) {
    unsigned char *buffer = writing ? source : destination;
    const size_t end = start + length;
    while (start < end) {
        size_t remaining = block;
        while (remaining) {
            count->calls++;
            ssize_t n = writing ? write(fd, buffer + start, remaining) : read(fd, buffer + start, remaining);
            if (n < 0 && errno == EINTR) { count->interrupted++; continue; }
            check(n > 0, "payload syscall");
            if ((size_t)n < remaining) count->short_count++;
            remaining -= (size_t)n;
            start += (size_t)n;
        }
    }
}

static void single(int fd[2], struct blocks block, size_t total, struct counters *writer, struct counters *reader) {
    size_t batch = block.write_size > block.read_size ? block.write_size : block.read_size;
    for (size_t offset = 0; offset < total; offset += batch) {
        bulk(1, fd[1], offset, batch, block.write_size, writer);
        bulk(0, fd[0], offset, batch, block.read_size, reader);
    }
}

static void writer_process(int fd, int gate, int ready, int cpu, struct blocks block) {
    pin(cpu);
    volatile unsigned char touch = 0;
    for (size_t i = 0; i < VOLUME; i += ALIGN) touch ^= source[i];
    (void)touch;
    struct counters warm = {0}, timed = {0};
    event(1, ready, 1);
    event(0, gate, 2);
    bulk(1, fd, 0, WARM, block.write_size, &warm);
    event(1, ready, 3);
    event(0, gate, 4);
    bulk(1, fd, 0, VOLUME, block.write_size, &timed);
    event(0, gate, 5);
    control(1, ready, &timed, sizeof(timed));
    _exit(0);
}

static void experiment(unsigned rep, int mode, int child_cpu, struct blocks block) {
    int fd[2], gate[2], ready[2];
    check(!pipe2(fd, O_CLOEXEC), "payload pipe");
    int capacity = fcntl(fd[0], F_GETPIPE_SZ);
    check(capacity >= (int)block.read_size && capacity >= (int)block.write_size, "single batch fits empty pipe");
    struct counters writer = {0}, reader = {0}, warm_w = {0}, warm_r = {0};
    uint64_t start, stop;
    if (mode == 0) {
        single(fd, block, WARM, &warm_w, &warm_r);
        check(!memcmp(source, destination, WARM), "warm data");
        memset(destination, 0xa4, VOLUME);
        start = now();
        single(fd, block, VOLUME, &writer, &reader);
        stop = now();
        close(fd[1]);
    } else {
        check(!pipe2(gate, O_CLOEXEC) && !pipe2(ready, O_CLOEXEC), "control pipes");
        pid_t child = fork();
        check(child >= 0, "fork");
        if (!child) {
            close(fd[0]); close(gate[1]); close(ready[0]);
            writer_process(fd[1], gate[0], ready[1], child_cpu, block);
        }
        close(fd[1]); close(gate[0]); close(ready[1]);
        event(0, ready[0], 1);
        event(1, gate[1], 2);
        bulk(0, fd[0], 0, WARM, block.read_size, &warm_r);
        event(0, ready[0], 3);
        check(!memcmp(source, destination, WARM), "warm peer data");
        memset(destination, 0xa4, VOLUME);
        start = now();
        event(1, gate[1], 4);
        bulk(0, fd[0], 0, VOLUME, block.read_size, &reader);
        stop = now();
        event(1, gate[1], 5);
        control(0, ready[0], &writer, sizeof(writer));
        close(gate[1]); close(ready[0]);
        int status;
        pid_t waited;
        do { waited = waitpid(child, &status, 0); } while (waited < 0 && errno == EINTR);
        check(waited == child && WIFEXITED(status) && WEXITSTATUS(status) == 0, "peer exit");
    }
    unsigned char byte;
    check(read(fd[0], &byte, 1) == 0, "EOF");
    close(fd[0]);
    check(!memcmp(source, destination, VOLUME) && stop > start, "timed payload/clock");
    printf("SPLIT_ROW rep=%u mode=%s w=%zu r=%zu bytes=%d ns=%" PRIu64
           " wcalls=%u wshort=%u wintr=%u rcalls=%u rshort=%u rintr=%u capacity=%d\n",
           rep, modes[mode], block.write_size, block.read_size, VOLUME, stop - start,
           writer.calls, writer.short_count, writer.interrupted, reader.calls, reader.short_count, reader.interrupted, capacity);
}

/* A user-space reference, not a subtraction from syscall timings. Prevent
   optimization from eliding or forwarding the intermediate buffer. */
static void memory_copy(size_t total, size_t block) {
    for (size_t start = 0; start < total; start += block) {
        memcpy(relay, source + start, block);
        __asm__ volatile("" : : "r"(relay) : "memory");
        memcpy(destination + start, relay, block);
    }
}

static void copy_reference(unsigned rep, size_t block) {
    memory_copy(WARM, block);
    check(!memcmp(source, destination, WARM), "copy warmup data");
    memset(destination, 0xa4, VOLUME);
    uint64_t start = now();
    memory_copy(VOLUME, block);
    uint64_t stop = now();
    check(stop > start && !memcmp(source, destination, VOLUME), "copy reference");
    printf("SPLIT_COPY rep=%u block=%zu bytes=%d ns=%" PRIu64 "\n", rep, block, VOLUME, stop - start);
}

int main(void) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    cpu_set_t allowed;
    check(!sched_getaffinity(0, sizeof(allowed), &allowed), "available CPUs");
    int cpus[2], count = 0;
    for (int i = 0; i < CPU_SETSIZE && count < 2; ++i) if (CPU_ISSET(i, &allowed)) cpus[count++] = i;
    check(count == 2, "two CPUs");
    pin(cpus[0]);
    destination = mmap(NULL, VOLUME, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    check(destination != MAP_FAILED && !((uintptr_t)source % ALIGN) && !((uintptr_t)destination % ALIGN), "page alignment");
    for (size_t i = 0; i < VOLUME; ++i) source[i] = (unsigned char)(i + (i >> 7) + 17 * (i >> 13));
    memset(destination, 0xa4, VOLUME);
    printf("SPLIT_META parent=%d cross=%d align=%d warm=%d bytes=%d reps=%d\n", cpus[0], cpus[1], ALIGN, WARM, VOLUME, REPEATS);
    const int variants = (int)(sizeof(options) / sizeof(options[0]));
    for (unsigned rep = 0; rep < REPEATS; ++rep) {
        for (int ref = 0; ref < 3; ++ref) copy_reference(rep + 1, options[rep ? 2 - ref : ref].write_size);
        for (int row = 0; row < variants * 3; ++row) {
            int index = rep ? variants * 3 - 1 - row : row;
            int mode = index % 3;
            experiment(rep + 1, mode, mode == 2 ? cpus[1] : cpus[0], options[index / 3]);
        }
    }
    puts("SPLIT_DONE");
    return 0;
}
