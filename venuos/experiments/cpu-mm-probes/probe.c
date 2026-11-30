/* Userspace CPU/MM diagnostics. Identical static binary per ISA on both OSes. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define MIB (1024UL * 1024UL)
#define STRIDE 4096UL
static unsigned sample, scale;
static int nohuge;
static volatile uint64_t sink;

static void die(const char *what) { perror(what); exit(1); }
static void require(int ok, const char *what) {
    if (!ok) { fprintf(stderr, "MICRO_FAIL %s\n", what); exit(1); }
}
static uint64_t now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) die("clock_gettime");
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + (uint64_t)t.tv_nsec;
}
static void pin(int cpu) {
    cpu_set_t set;
    CPU_ZERO(&set); CPU_SET(cpu, &set);
    if (sched_setaffinity(0, sizeof(set), &set)) die("sched_setaffinity");
    require(sched_getcpu() == cpu, "guest CPU placement");
}
static uint64_t begin(const char *name) {
    printf("MICRO_BEGIN %s\n", name); fflush(stdout);
    return now();
}
static void emit(const char *name, uint64_t ns, uint64_t ops, uint64_t bytes,
                 uint64_t value) {
    require(ns > 0 && ops > 0, "positive measurement");
    printf("MICRO_RESULT {\"case\":\"%s\",\"sample\":%u,\"ns\":%" PRIu64
           ",\"operations\":%" PRIu64 ",\"bytes\":%" PRIu64
           ",\"check\":\"%016" PRIx64 "\"}\n", name, sample, ns, ops, bytes, value);
    fflush(stdout);
}
static void finish(const char *name, uint64_t start, uint64_t ops,
                   uint64_t bytes, uint64_t value) {
    emit(name, now() - start, ops, bytes, value);
}
static void *area(size_t n, int prot) {
    void *p = mmap(NULL, n, prot, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p == MAP_FAILED) die("mmap");
    return p;
}
static void release(void *p, size_t n) { if (munmap(p, n)) die("munmap"); }
static void fill_slots(void *p, size_t n, uint64_t value) {
    for (size_t i = 0; i < n; i += STRIDE)
        *(volatile uint64_t *)((char *)p + i) = value;
}
static uint64_t read_slots(const void *p, size_t n) {
    uint64_t sum = 0;
    for (size_t i = 0; i < n; i += STRIDE)
        sum += *(const volatile uint64_t *)((const char *)p + i);
    return sum;
}
static uint64_t integer_work(uint64_t count, uint64_t value) {
    for (uint64_t i = 0; i < count; ++i) {
        value = value * UINT64_C(6364136223846793005) + UINT64_C(1442695040888963407);
        value ^= value >> 29;
        value *= UINT64_C(0xff51afd7ed558ccd);
        value ^= value >> 32;
    }
    __asm__ volatile("" : "+r"(value) :: "memory");
    return value;
}
static double pi_work(uint64_t count) {
    double sum = 0.0;
    for (uint64_t i = 0; i < count; ++i)
        sum += (i & 1 ? -1.0 : 1.0) / (2.0 * (double)i + 1.0);
    __asm__ volatile("" : "+m"(sum) :: "memory");
    return 4.0 * sum;
}
static void cpu_probes(uint64_t seed) {
    sink = integer_work(10000, seed);
    uint64_t n = UINT64_C(20000000) * scale;
    uint64_t t = begin("integer");
    uint64_t value = integer_work(n, seed);
    finish("integer", t, n, 0, value); sink = value;
    (void)pi_work(1000);
    n = UINT64_C(4000000) * scale;
    t = begin("pi"); double pi = pi_work(n); uint64_t elapsed = now() - t;
    require(pi > 3.141592653589793 - 2.0 / (double)n &&
            pi < 3.141592653589793 + 2.0 / (double)n, "pi convergence");
    uint64_t bits; memcpy(&bits, &pi, sizeof(bits));
    emit("pi", elapsed, n, 0, bits); sink = bits;
    printf("MICRO_PI %.15f\n", pi);
    n = UINT64_C(50000) * scale;
    t = begin("getpid"); value = 0;
    for (uint64_t i = 0; i < n; ++i) {
        long pid = syscall(SYS_getpid);
        if (pid <= 0) die("getpid");
        value += (uint64_t)pid;
    }
    finish("getpid", t, n, 0, value); sink = value;
}
static void warm_memory(void) {
    size_t n = 32 * MIB;
    uint64_t *a = area(n, PROT_READ | PROT_WRITE);
    uint64_t *b = area(n, PROT_READ | PROT_WRITE);
    memset(a, 1, n); memset(b, 2, n);
    unsigned passes = 16 * scale;
    uint64_t t = begin("warm_read_dense"), value = 0;
    for (unsigned pass = 0; pass < passes; ++pass) {
        __asm__ volatile("" ::: "memory");
        for (size_t i = 0; i < n / sizeof(*a); ++i) value += a[i];
    }
    uint64_t elapsed = now() - t;
    uint64_t expected = UINT64_C(0x0101010101010101) * (n / sizeof(*a)) * passes;
    require(value == expected, "dense read checksum");
    emit("warm_read_dense", elapsed, (n / sizeof(*a)) * passes, n * passes, value);
    t = begin("warm_memcpy");
    for (unsigned pass = 0; pass < passes; ++pass) {
        memcpy(a, b, n); __asm__ volatile("" :: "r"(a) : "memory");
    }
    elapsed = now() - t;
    require(memcmp(a, b, n) == 0, "memcpy contents");
    emit("warm_memcpy", elapsed, passes, n * passes, a[0]);
    release(a, n); release(b, n);
}
static void chase(size_t n, const char *name) {
    size_t count = n / STRIDE;
    uint64_t *p = area(n, PROT_READ | PROT_WRITE);
    size_t *order = malloc(count * sizeof(*order));
    if (!order) die("malloc order");
    for (size_t i = 0; i < count; ++i) order[i] = i;
    uint64_t rng = 1234567;
    for (size_t i = count; i > 1; --i) {
        rng = rng * UINT64_C(6364136223846793005) + 1;
        size_t j = rng % i, tmp = order[i - 1]; order[i - 1] = order[j]; order[j] = tmp;
    }
    for (size_t i = 0; i < count; ++i)
        p[order[i] * (STRIDE / sizeof(*p))] = order[(i + 1) % count];
    uint64_t index = order[0];
    /* Equal dependent-load counts for both footprints. */
    uint64_t iterations = UINT64_C(2097152) * scale;
    require(iterations % count == 0, "complete chase cycles");
    uint64_t t = begin(name);
    for (uint64_t i = 0; i < iterations; ++i)
        index = *(volatile uint64_t *)&p[index * (STRIDE / sizeof(*p))];
    uint64_t elapsed = now() - t;
    require(index == order[0], "chase cycle closure");
    emit(name, elapsed, iterations, n, index);
    free(order); release(p, n);
}
static void anonymous_cycle(void) {
    enum { BATCH = 4 };
    const size_t n = 32 * MIB; void *p[BATCH];
    uint64_t outer = begin("anon_cycle"), t = now();
    for (unsigned i = 0; i < BATCH; ++i) p[i] = area(n, PROT_READ | PROT_WRITE);
    uint64_t mapped = now() - t; t = now(); uint64_t sum = 0;
    for (unsigned i = 0; i < BATCH; ++i) sum += read_slots(p[i], n);
    uint64_t read = now() - t; require(sum == 0, "anonymous zero fill"); t = now();
    for (unsigned i = 0; i < BATCH; ++i) fill_slots(p[i], n, 7);
    uint64_t write = now() - t;
    for (unsigned i = 0; i < BATCH; ++i) require(read_slots(p[i], n) == 7 * n / STRIDE, "anonymous writes");
    t = now(); for (unsigned i = 0; i < BATCH; ++i) release(p[i], n);
    uint64_t unmapped = now() - t;
    finish("anon_cycle", outer, BATCH, BATCH * n, sum);
    emit("anon_map_rw", mapped, BATCH, BATCH * n, 0);
    emit("anon_first_read", read, BATCH * n / STRIDE, BATCH * n, sum);
    emit("anon_first_write", write, BATCH * n / STRIDE, BATCH * n, 7);
    emit("anon_unmap_resident", unmapped, BATCH, BATCH * n, 0);
}
static void empty_mapping(void) {
    uint64_t count = 1000 * scale, t = begin("map_none_unmap");
    for (uint64_t i = 0; i < count; ++i) {
        void *p = mmap(NULL, 64 * 1024, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (p == MAP_FAILED) die("mmap none");
        release(p, 64 * 1024);
    }
    finish("map_none_unmap", t, count, count * 64 * 1024, 0);
}
static void protect_one(size_t n, unsigned cycles, const char *name, int noop) {
    void *p = area(n, PROT_READ | PROT_WRITE); fill_slots(p, n, 9);
    uint64_t t = begin(name);
    for (unsigned i = 0; i < cycles * scale; ++i) {
        if (mprotect(p, n, noop ? PROT_READ | PROT_WRITE : PROT_READ)) die("mprotect read");
        if (mprotect(p, n, PROT_READ | PROT_WRITE)) die("mprotect write");
    }
    uint64_t elapsed = now() - t;
    require(read_slots(p, n) == 9 * n / STRIDE, "protection retained contents");
    emit(name, elapsed, 2ULL * cycles * scale, 2ULL * cycles * scale * n, 9);
    release(p, n);
}
static void fresh_protection(void) {
    size_t n = 32 * MIB; void *p = area(n, PROT_NONE);
    uint64_t t = begin("protect_fresh_rw");
    if (mprotect(p, n, PROT_READ | PROT_WRITE)) die("mprotect fresh");
    uint64_t elapsed = now() - t;
    emit("protect_fresh_rw", elapsed, 1, n, 0);
    t = begin("protect_fresh_write"); fill_slots(p, n, 11); elapsed = now() - t;
    require(read_slots(p, n) == 11 * n / STRIDE, "fresh protection content");
    emit("protect_fresh_write", elapsed, n / STRIDE, n, 11); release(p, n);
}
static void discard(void) {
    size_t n = 32 * MIB; void *p = area(n, PROT_READ | PROT_WRITE); fill_slots(p, n, 13);
    uint64_t advice = 0, read = 0, write = 0, outer = begin("discard_cycle");
    unsigned count = 4 * scale;
    for (unsigned i = 0; i < count; ++i) {
        uint64_t t = now(); if (madvise(p, n, MADV_DONTNEED)) die("MADV_DONTNEED");
        advice += now() - t; t = now(); uint64_t sum = read_slots(p, n);
        read += now() - t; require(sum == 0, "discard zero contents");
        t = now(); fill_slots(p, n, 13); write += now() - t;
    }
    finish("discard_cycle", outer, count, count * n, 13);
    emit("discard_advice", advice, count, count * n, 0);
    emit("discard_refault_read", read, count * n / STRIDE, count * n, 0);
    emit("discard_refault_write", write, count * n / STRIDE, count * n, 13);
    require(read_slots(p, n) == 13 * n / STRIDE, "discard final writes"); release(p, n);
}
static void fork_probe(size_t n, unsigned count, int cow, const char *name) {
    void *p = n ? area(n, PROT_READ | PROT_WRITE) : NULL;
    if (n) fill_slots(p, n, 17);
    uint64_t t = begin(name);
    for (unsigned i = 0; i < count * scale; ++i) {
        pid_t pid = fork(); if (pid < 0) die("fork");
        if (pid == 0) {
            if (n && read_slots(p, n) != 17 * n / STRIDE) _exit(2);
            if (cow) { fill_slots(p, n, 19); if (read_slots(p, n) != 19 * n / STRIDE) _exit(3); }
            _exit(0);
        }
        int status;
        if (waitpid(pid, &status, 0) != pid) die("waitpid");
        require(WIFEXITED(status) && WEXITSTATUS(status) == 0, "fork child result");
    }
    uint64_t elapsed = now() - t;
    if (n) require(read_slots(p, n) == 17 * n / STRIDE, "parent COW isolation");
    emit(name, elapsed, count * scale, count * scale * n, 17);
    if (n) release(p, n);
}
struct peer_state { const void *p; size_t n; atomic_int ready, stop; uint64_t passes; };
static void *peer(void *arg) {
    struct peer_state *s = arg; pin(1); uint64_t value = read_slots(s->p, s->n);
    require(value == 23 * s->n / STRIDE, "peer initial contents");
    atomic_store_explicit(&s->ready, 1, memory_order_release);
    while (!atomic_load_explicit(&s->stop, memory_order_acquire)) {
        value = read_slots(s->p, s->n); require(value == 23 * s->n / STRIDE, "peer contents");
        ++s->passes;
    }
    return NULL;
}
static void remote_protect(void) {
    size_t n = 2 * MIB; void *p = area(n, PROT_READ | PROT_WRITE); fill_slots(p, n, 23);
    struct peer_state state = {.p = p, .n = n}; pthread_t worker;
    int error = pthread_create(&worker, NULL, peer, &state);
    if (error) { errno = error; die("pthread_create"); }
    while (!atomic_load_explicit(&state.ready, memory_order_acquire)) sched_yield();
    uint64_t t = begin("protect_remote_2m");
    for (unsigned i = 0; i < 32 * scale; ++i) {
        if (mprotect(p, n, PROT_READ) || mprotect(p, n, PROT_READ | PROT_WRITE)) die("remote mprotect");
    }
    uint64_t elapsed = now() - t;
    atomic_store_explicit(&state.stop, 1, memory_order_release);
    error = pthread_join(worker, NULL); if (error) { errno = error; die("pthread_join"); }
    require(state.passes > 0, "peer progressed");
    emit("protect_remote_2m", elapsed, 64 * scale, 64 * scale * n, state.passes);
    release(p, n); pin(0);
}
static void file_mapping(void) {
    const size_t n = 16 * MIB, chunk = MIB;
    int fd = open("/venuos-micro.data", O_CREAT | O_TRUNC | O_RDWR, 0600);
    if (fd < 0) die("open file");
    unsigned char *buf = malloc(chunk); if (!buf) die("malloc file"); memset(buf, 0x5a, chunk);
    for (size_t i = 0; i < n; i += chunk)
        if (pwrite(fd, buf, chunk, (off_t)i) != (ssize_t)chunk) die("pwrite file");
    if (fsync(fd)) die("fsync file");
    for (size_t i = 0; i < n; i += chunk)
        if (pread(fd, buf, chunk, (off_t)i) != (ssize_t)chunk) die("warm pread");
    uint64_t outer = begin("file_private_cycle"), t = now();
    void *p = mmap(NULL, n, PROT_READ | PROT_WRITE, MAP_PRIVATE, fd, 0);
    if (p == MAP_FAILED) die("file mmap");
    uint64_t mapped = now() - t; t = now(); uint64_t value = read_slots(p, n);
    uint64_t read = now() - t; require(value == UINT64_C(0x5a5a5a5a5a5a5a5a) * (n / STRIDE), "file inherited contents");
    t = now(); fill_slots(p, n, 29); uint64_t write = now() - t;
    require(read_slots(p, n) == 29 * n / STRIDE, "file private writes");
    t = now(); release(p, n); uint64_t unmapped = now() - t;
    finish("file_private_cycle", outer, 1, n, 29);
    emit("file_map", mapped, 1, n, 0); emit("file_first_read", read, n / STRIDE, n, value);
    emit("file_private_write", write, n / STRIDE, n, 29); emit("file_unmap", unmapped, 1, n, 0);
    for (size_t i = 0; i < n; i += chunk) {
        if (pread(fd, buf, chunk, (off_t)i) != (ssize_t)chunk) die("verify pread");
        for (size_t k = 0; k < chunk; ++k) require(buf[k] == 0x5a, "file COW isolation");
    }
    free(buf); if (close(fd) || unlink("/venuos-micro.data")) die("file cleanup");
}
struct compute_group {
    atomic_uint ready, start;
    uint64_t iterations, seed, values[12], elapsed[12];
};
struct compute_worker { struct compute_group *group; unsigned cpu; };
static void *compute_peer(void *argument) {
    struct compute_worker *worker = argument;
    struct compute_group *group = worker->group;
    pin((int)worker->cpu);
    uint64_t seed = group->seed + worker->cpu;
    group->values[worker->cpu] = integer_work(10000, seed);
    atomic_fetch_add_explicit(&group->ready, 1, memory_order_release);
    while (!atomic_load_explicit(&group->start, memory_order_acquire)) sched_yield();
    uint64_t start = now();
    group->values[worker->cpu] = integer_work(group->iterations, seed);
    group->elapsed[worker->cpu] = now() - start;
    return NULL;
}
static void parallel_integer(void) {
    struct compute_group group = {.iterations = UINT64_C(20000000) * scale,
                                  .seed = UINT64_C(0x123456789abcdef) + sample};
    struct compute_worker workers[12]; pthread_t threads[12];
    for (unsigned i = 0; i < 12; ++i) {
        workers[i] = (struct compute_worker){.group = &group, .cpu = i};
        int error = pthread_create(&threads[i], NULL, compute_peer, &workers[i]);
        if (error) { errno = error; die("compute pthread_create"); }
    }
    while (atomic_load_explicit(&group.ready, memory_order_acquire) != 12) sched_yield();
    uint64_t t = begin("integer_12_total");
    atomic_store_explicit(&group.start, 1, memory_order_release);
    for (unsigned i = 0; i < 12; ++i) {
        int error = pthread_join(threads[i], NULL);
        if (error) { errno = error; die("compute pthread_join"); }
    }
    uint64_t elapsed = now() - t, value = 0, maximum = 0;
    for (unsigned i = 0; i < 12; ++i) {
        value ^= group.values[i];
        if (group.elapsed[i] > maximum) maximum = group.elapsed[i];
    }
    emit("integer_12_total", elapsed, 12 * group.iterations, 0, value);
    emit("integer_12_max_work", maximum, group.iterations, 0, value);
    printf("MICRO_CPU_THREADS {\"ns\":[");
    for (unsigned i = 0; i < 12; ++i)
        printf("%s%" PRIu64, i ? "," : "", group.elapsed[i]);
    puts("]}");
}
static unsigned number(const char *s) {
    char *end; errno = 0; unsigned long value = strtoul(s, &end, 10);
    require(!errno && *s >= '0' && *s <= '9' && !*end && value > 0 && value <= 100, "positive argument <= 100");
    return (unsigned)value;
}
int main(int argc, char **argv) {
    require(argc == 4 || argc == 5, "usage: probe SAMPLE SCALE default|nohuge [cpu|all]");
    sample = number(argv[1]); scale = number(argv[2]);
    require(!strcmp(argv[3], "default") || !strcmp(argv[3], "nohuge"), "page policy argument");
    nohuge = !strcmp(argv[3], "nohuge");
    require(argc == 4 || !strcmp(argv[4], "cpu") || !strcmp(argv[4], "all"), "group argument");
    setvbuf(stdout, NULL, _IOLBF, 0); pin(0);
    if (nohuge && prctl(PR_SET_THP_DISABLE, 1, 0, 0, 0)) die("PR_SET_THP_DISABLE");
    printf("MICRO_META {\"page_size\":%ld,\"stride\":%lu,\"scale\":%u,\"policy\":\"%s\",\"cpu\":0,\"sample\":%u}\n",
           sysconf(_SC_PAGESIZE), STRIDE, scale, argv[3], sample);
    cpu_probes(UINT64_C(0x123456789abcdef) + sample);
    if (argc == 4 || !strcmp(argv[4], "all")) {
        warm_memory(); chase(32 * 1024, "chase_32k"); chase(32 * MIB, "chase_32m");
        empty_mapping(); anonymous_cycle(); fresh_protection();
        protect_one(64 * 1024, 128, "protect_resident_64k", 0);
        protect_one(2 * MIB, 32, "protect_resident_2m", 0);
        protect_one(16 * MIB, 4, "protect_resident_16m", 0);
        protect_one(16 * MIB, 128, "protect_noop_16m", 1);
        discard(); fork_probe(0, 32, 0, "fork_empty");
        fork_probe(32 * MIB, 8, 0, "fork_resident");
        fork_probe(32 * MIB, 8, 1, "fork_cow"); file_mapping(); remote_protect();
    }
    parallel_integer();
    require(sched_getcpu() == 0, "final CPU placement");
    puts("MICRO_ALL_PASSED"); return 0;
}
