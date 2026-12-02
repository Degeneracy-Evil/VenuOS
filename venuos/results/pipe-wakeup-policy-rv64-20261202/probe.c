#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>
#include <time.h>
#include <sys/syscall.h>

enum { N = 1048576, WARM = 131072, MAX_EVENTS = 4096 };
enum topology { IDLE, SINGLE, SAME, CROSS };
struct testcase { const char *name; enum topology mode; int cap, write, read, record, reader_policy, writer_policy; };
static const struct testcase cases[] = {
    {"idle", IDLE, 65536, 4096, 4096, 0, SCHED_OTHER, SCHED_OTHER},
    {"single", SINGLE, 65536, 4096, 4096, 0, SCHED_OTHER, SCHED_OTHER},
    {"other_other_quiet", SAME, 65536, 4096, 4096, 0, SCHED_OTHER, SCHED_OTHER},
    {"other_other_runs", SAME, 65536, 4096, 4096, 1, SCHED_OTHER, SCHED_OTHER},
    {"other_batch_quiet", SAME, 65536, 4096, 4096, 0, SCHED_OTHER, SCHED_BATCH},
    {"other_batch_runs", SAME, 65536, 4096, 4096, 1, SCHED_OTHER, SCHED_BATCH},
    {"batch_other_quiet", SAME, 65536, 4096, 4096, 0, SCHED_BATCH, SCHED_OTHER},
    {"batch_other_runs", SAME, 65536, 4096, 4096, 1, SCHED_BATCH, SCHED_OTHER},
    {"batch_batch_quiet", SAME, 65536, 4096, 4096, 0, SCHED_BATCH, SCHED_BATCH},
    {"batch_batch_runs", SAME, 65536, 4096, 4096, 1, SCHED_BATCH, SCHED_BATCH},
    {"other_other_onepage", SAME, 4096, 4096, 4096, 1, SCHED_OTHER, SCHED_OTHER},
};
static const char *keys[] = {
    "context_switches", "context_switches_preempted", "context_switches_blocked",
    "context_switches_yield", "context_switches_exited", "context_switches_migrated",
    "direct_wake_preemptions", "pipe_read_calls", "pipe_write_calls", "pipe_read_bytes",
    "pipe_write_bytes", "pipe_read_waits", "pipe_write_waits", "pipe_wait_registrations",
    "pipe_wait_registration_races", "pipe_wake_calls", "pipe_wake_direct_attempts",
    "pipe_wake_direct_delivered", "pipe_wake_direct_retry", "pipe_wake_direct_stale",
    "pipe_wake_poll_delivered", "pipe_write_reader_wakes_before_wait",
    "pipe_write_reader_wakes_final", "pipe_write_writer_wakes_final",
    "direct_wake_attempts", "direct_wake_enqueues", "direct_wake_current_kept",
    "fair_wake_wakee_ineligible", "fair_wake_current_ineligible", "fair_wake_current_protected",
    "fair_wake_deadline_precedes", "fair_wake_deadline_loses", "fair_pick_protected_current",
    "pi_mutex_lock_attempts", "pi_mutex_fast_acquisitions", "pi_mutex_slow_entries",
    "pi_mutex_waiter_registrations", "pi_mutex_waiter_parks", "pi_mutex_contended_releases",
    "clockevent_irqs", "task_work_scheduler_tick_events", "task_work_deadline_events",
    "runtime_preempt_guard_entries", "preempt_guard_irq_return_entries"
};
enum { KEY_COUNT = sizeof(keys) / sizeof(keys[0]) };
struct stats { unsigned calls, short_io, intr; };
struct shared {
    _Atomic unsigned used;
    int events[MAX_EVENTS];
    struct stats wrote;
    long voluntary, involuntary;
    _Alignas(4096) unsigned char dest[N];
};
static struct shared *sh;
static _Alignas(4096) unsigned char input[N];
static int starry, linux_guest;
static int cpus[2];

static void need(int ok, const char *label) {
    if (!ok) { fprintf(stderr, "ATTR_FAIL %s errno=%d\n", label, errno); _exit(1); }
}

static void pin(int cpu) {
    cpu_set_t mask;
    CPU_ZERO(&mask); CPU_SET(cpu, &mask);
    need(!sched_setaffinity(0, sizeof(mask), &mask), "set affinity");
    for (int i = 0; i < 1000 && sched_getcpu() != cpu; ++i) sched_yield();
    CPU_ZERO(&mask);
    need(!sched_getaffinity(0, sizeof(mask), &mask) && CPU_COUNT(&mask) == 1 &&
         CPU_ISSET(cpu, &mask) && sched_getcpu() == cpu, "CPU placement");
}

static void signal_event(int fd, int writing) {
    uint64_t one = 1;
    ssize_t n;
    do { n = writing ? write(fd, &one, sizeof(one)) : read(fd, &one, sizeof(one)); }
    while (n < 0 && errno == EINTR);
    need(n == sizeof(one) && one == 1, "eventfd rendezvous");
}

static void snapshot(uint64_t *values) {
    if (!starry) return;
    FILE *file = fopen("/sys/kernel/debug/scheduler_metrics", "r");
    need(file != NULL, "scheduler_metrics unavailable");
    char line[256], field[112];
    unsigned found = 0;
    while (fgets(line, sizeof(line), file)) {
        uint64_t value;
        if (sscanf(line, "%111s %" SCNu64, field, &value) != 2) continue;
        for (unsigned k = 0; k < KEY_COUNT; ++k) if (!strcmp(field, keys[k])) {
            values[k] = value; found++; break;
        }
    }
    need(!ferror(file) && !fclose(file) && found == KEY_COUNT, "incomplete scheduler metrics");
}

static uint64_t timestamp(void) {
    struct timespec value;
    need(!clock_gettime(CLOCK_MONOTONIC, &value), "clock");
    return (uint64_t)value.tv_sec * 1000000000 + value.tv_nsec;
}

static void set_policy(int policy) {
    struct sched_param p = { .sched_priority = 0 };
    /* musl's sched_{get,set}scheduler are ENOSYS stubs on this toolchain. */
    long current = syscall(SYS_sched_getscheduler, 0);
    need(current >= 0, "read original kernel policy");
    if (current != policy)
        need(syscall(SYS_sched_setscheduler, 0, policy, &p) == 0, "set kernel fair policy");
    need(syscall(SYS_sched_getscheduler, 0) == policy, "read back kernel fair policy");
}

static void usage(struct rusage *r) {
    if (linux_guest) need(!getrusage(RUSAGE_SELF, r), "Linux per-process getrusage");
}

static void io_block(int writer, int fd, int start, int count, int block, int record, struct stats *s) {
    for (int end = start + count; start < end;) {
        int remaining = block;
        while (remaining) {
            ssize_t n = writer ? write(fd, input + start, remaining) : read(fd, sh->dest + start, remaining);
            ++s->calls;
            if (n < 0 && errno == EINTR) { ++s->intr; continue; }
            need(n > 0, "pipe data");
            if (n < remaining) ++s->short_io;
            if (record) {
                unsigned i = atomic_fetch_add_explicit(&sh->used, 1, memory_order_relaxed);
                need(i < MAX_EVENTS, "completion trace capacity");
                sh->events[i] = writer ? (int)n : -(int)n;
            }
            start += (int)n; remaining -= (int)n;
        }
    }
}

static void lone(int fd[2], int count, int block, struct stats *w, struct stats *r) {
    for (int start = 0; start < count; start += block) {
        io_block(1, fd[1], start, block, block, 0, w);
        io_block(0, fd[0], start, block, block, 0, r);
    }
}

static void peer(const struct testcase *c, int fd, int gate, int ready) {
    pin(c->mode == CROSS ? cpus[1] : cpus[0]);
    set_policy(c->writer_policy);
    struct stats w = {0}, warm = {0};
    struct rusage before = {0}, after = {0};
    volatile unsigned char touched = 0;
    for (int i = 0; i < N; i += 4096) touched ^= input[i];
    (void)touched;
    signal_event(ready, 1);
    signal_event(gate, 0);
    io_block(1, fd, 0, WARM, c->write, 0, &warm);
    signal_event(ready, 1);
    signal_event(gate, 0);
    usage(&before);
    io_block(1, fd, 0, N, c->write, c->record, &w);
    usage(&after);
    sh->wrote = w;
    sh->voluntary = after.ru_nvcsw - before.ru_nvcsw;
    sh->involuntary = after.ru_nivcsw - before.ru_nivcsw;
    /* Keep this task alive until the read side has closed its measurement. */
    signal_event(gate, 0);
    _exit(0);
}

static void print_bursts(const struct testcase *c, int rep) {
    unsigned count = atomic_load_explicit(&sh->used, memory_order_relaxed);
    printf("ATTR_RUNS case=%s rep=%d", c->name, rep);
    for (unsigned i = 0; i < count;) {
        unsigned begin = i;
        int writing = sh->events[i] > 0, bytes = 0;
        while (i < count && (sh->events[i] > 0) == writing) bytes += abs(sh->events[i++]);
        printf(" %c%u/%d", writing ? 'W' : 'R', i - begin, bytes);
    }
    putchar('\n');
}

static void run_case(const struct testcase *c, int rep) {
    set_policy(c->reader_policy);
    int fd[2], gate = -1, ready = -1;
    pid_t child = -1;
    need(!pipe2(fd, O_CLOEXEC), "pipe2");
    int capacity = fcntl(fd[0], F_GETPIPE_SZ);
    if (capacity != c->cap) need(fcntl(fd[0], F_SETPIPE_SZ, c->cap) == c->cap, "resize");
    need(fcntl(fd[0], F_GETPIPE_SZ) == c->cap, "actual capacity");
    struct stats w = {0}, r = {0}, warm = {0};
    uint64_t before[KEY_COUNT] = {0}, after[KEY_COUNT] = {0};
    struct rusage begin = {0}, end = {0};
    memset(sh, 0, sizeof(*sh));
    atomic_init(&sh->used, 0);
    if (c->mode == SAME || c->mode == CROSS) {
        gate = eventfd(0, EFD_CLOEXEC); ready = eventfd(0, EFD_CLOEXEC);
        need(gate >= 0 && ready >= 0, "eventfd");
        child = fork(); need(child >= 0, "fork");
        if (!child) { close(fd[0]); peer(c, fd[1], gate, ready); }
        close(fd[1]);
        signal_event(ready, 0); signal_event(gate, 1);
        io_block(0, fd[0], 0, WARM, c->read, 0, &warm);
        signal_event(ready, 0);
    } else if (c->mode == SINGLE) {
        lone(fd, WARM, c->write, &w, &warm);
        memset(&w, 0, sizeof(w));
    }
    if (c->mode != IDLE) need(!memcmp(input, sh->dest, WARM), "warm contents");
    memset(sh->dest, 0x4e, N);
    snapshot(before);
    usage(&begin);
    uint64_t started = timestamp();
    if (child > 0) {
        signal_event(gate, 1);
        io_block(0, fd[0], 0, N, c->read, c->record, &r);
    } else if (c->mode == SINGLE) {
        lone(fd, N, c->write, &w, &r);
    }
    uint64_t stopped = timestamp();
    usage(&end);
    snapshot(after);
    if (child > 0) {
        int status;
        signal_event(gate, 1);
        need(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 0, "peer exit");
        w = sh->wrote;
        close(gate); close(ready);
    } else close(fd[1]);
    unsigned char byte;
    need(read(fd[0], &byte, 1) == 0, "EOF");
    close(fd[0]);
    need(c->mode == IDLE || !memcmp(input, sh->dest, N), "payload content");
    printf("ATTR_ROW case=%s rep=%d cap=%d bytes=%d wcalls=%u wshort=%u wintr=%u rcalls=%u rshort=%u rintr=%u\n",
           c->name, rep, c->cap, c->mode == IDLE ? 0 : N, w.calls, w.short_io, w.intr, r.calls, r.short_io, r.intr);
    printf("POLICY_WINDOW case=%s rep=%d reader=%d writer=%d ns=%" PRIu64 "\n",
           c->name, rep, c->reader_policy, c->writer_policy, stopped - started);
    if (starry) {
        printf("ATTR_QPERF case=%s rep=%d", c->name, rep);
        for (unsigned k = 0; k < KEY_COUNT; ++k) {
            need(after[k] >= before[k], "monotonic counters");
            printf(" %s=%" PRIu64, keys[k], after[k] - before[k]);
        }
        putchar('\n');
    } else if (linux_guest) {
        printf("ATTR_LINUX case=%s rep=%d reader_v=%ld reader_i=%ld writer_v=%ld writer_i=%ld\n",
               c->name, rep, end.ru_nvcsw - begin.ru_nvcsw, end.ru_nivcsw - begin.ru_nivcsw, sh->voluntary, sh->involuntary);
    }
    if (c->record) print_bursts(c, rep);
}

int main(int argc, char **argv) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    need(argc == 2 && (!strcmp(argv[1], "linux") || !strcmp(argv[1], "starry") || !strcmp(argv[1], "native")), "specify linux, starry or native");
    starry = !strcmp(argv[1], "starry");
    linux_guest = !strcmp(argv[1], "linux");
    cpu_set_t available;
    need(!sched_getaffinity(0, sizeof(available), &available), "allowed CPUs");
    int count = 0;
    for (int i = 0; i < CPU_SETSIZE && count < 2; ++i) if (CPU_ISSET(i, &available)) cpus[count++] = i;
    need(count == 2, "two CPUs");
    pin(cpus[0]);
    sh = mmap(NULL, sizeof(*sh), PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    need(sh != MAP_FAILED && !((uintptr_t)sh->dest % 4096) && !((uintptr_t)input % 4096), "aligned shared pages");
    for (int i = 0; i < N; ++i) input[i] = (unsigned char)(i + (i >> 7) + 17 * (i >> 13));
    memset(sh, 0x23, sizeof(*sh));
    printf("ATTR_META system=%s parent=%d cross=%d bytes=%d warm=%d\n", argv[1], cpus[0], cpus[1], N, WARM);
    const int size = (int)(sizeof(cases) / sizeof(cases[0]));
    for (int rep = 1; rep <= 4; ++rep) for (int j = 0; j < size; ++j) {
        int index = ((rep & 1) ? j : (size - 1 - j));
        if (rep >= 3) index = (index + size / 2) % size;
        run_case(&cases[index], rep);
    }
    puts("ATTR_DONE");
    return 0;
}
