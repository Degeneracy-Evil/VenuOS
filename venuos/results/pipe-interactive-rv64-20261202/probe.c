#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { WARM = 8, SAMPLES = 96, TOTAL = WARM + SAMPLES, PERIOD_NS = 12000000 };
struct message { uint64_t sequence, check; };
struct sample { uint64_t sent, received, target; unsigned announced; };
struct shared {
    _Alignas(64) _Atomic unsigned ready;
    _Alignas(64) _Atomic unsigned stop;
    _Alignas(64) _Atomic uint64_t work;
    uint64_t checksum;
    struct sample samples[TOTAL];
};

static void require(int ok, const char *where) {
    if (!ok) {
        dprintf(STDERR_FILENO, "LAT_FAIL %s errno=%d\n", where, errno);
        _exit(1);
    }
}

static uint64_t now(void) {
    struct timespec ts;
    require(clock_gettime(CLOCK_MONOTONIC, &ts) == 0, "monotonic clock");
    return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static void until(uint64_t deadline) {
    for (;;) {
        uint64_t current = now();
        if (current >= deadline)
            return;
        uint64_t delta = deadline - current;
        struct timespec delay = {delta / 1000000000, delta % 1000000000};
        require(nanosleep(&delay, NULL) == 0 || errno == EINTR, "sleep");
    }
}

static void pin(int cpu) {
    cpu_set_t mask;
    CPU_ZERO(&mask);
    CPU_SET(cpu, &mask);
    require(sched_setaffinity(0, sizeof(mask), &mask) == 0, "set affinity");
    for (int i = 0; i < 1000 && sched_getcpu() != cpu; ++i)
        sched_yield();
    CPU_ZERO(&mask);
    require(sched_getaffinity(0, sizeof(mask), &mask) == 0 && CPU_COUNT(&mask) == 1
            && CPU_ISSET(cpu, &mask) && sched_getcpu() == cpu, "affinity readback");
}

static void set_policy(int policy) {
    struct sched_param param = {.sched_priority = 0};
    require(syscall(SYS_sched_setscheduler, 0, policy, &param) == 0 &&
            syscall(SYS_sched_getscheduler, 0) == policy, "policy readback");
}

static void wait_child(pid_t child) {
    int status = 0;
    require(waitpid(child, &status, 0) == child && WIFEXITED(status)
            && WEXITSTATUS(status) == 0, "child status");
}

static void burn(struct shared *s, int cpu) {
    pin(cpu);
    set_policy(SCHED_OTHER);
    uint64_t value = 1771, blocks = 0;
    while (!atomic_load_explicit(&s->stop, memory_order_acquire)) {
        for (unsigned i = 0; i < 1024; ++i) {
            value ^= value << 13;
            value ^= value >> 7;
            value ^= value << 17;
        }
        atomic_store_explicit(&s->work, ++blocks, memory_order_release);
    }
    s->checksum = value;
    _exit(0);
}

static void receive(struct shared *s, int fd, int cpu, int policy) {
    pin(cpu);
    set_policy(policy);
    for (unsigned i = 0; i < TOTAL; ++i) {
        struct message message;
        atomic_store_explicit(&s->ready, i + 1, memory_order_release);
        require(read(fd, &message, sizeof(message)) == sizeof(message), "one atomic message");
        s->samples[i].received = now();
        require(message.sequence == i && message.check == (UINT64_C(0x58d107acbf40) ^ i),
                "sequence and payload check");
    }
    struct message tail;
    require(read(fd, &tail, sizeof(tail)) == 0, "end of stream");
    _exit(0);
}

static void trial(int rep, int policy, int receiver_cpu, int sender_cpu) {
    struct shared *s = mmap(NULL, sizeof(*s), PROT_READ | PROT_WRITE,
                            MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    require(s != MAP_FAILED, "resident shared samples");
    memset(s, 0, sizeof(*s));
    int fd[2];
    require(pipe(fd) == 0, "pipe");
    pid_t worker = fork();
    require(worker >= 0, "worker fork");
    if (worker == 0) {
        close(fd[0]);
        close(fd[1]);
        burn(s, receiver_cpu);
    }
    pid_t receiver = fork();
    require(receiver >= 0, "receiver fork");
    if (receiver == 0) {
        close(fd[1]);
        receive(s, fd[0], receiver_cpu, policy);
    }
    close(fd[0]);
    require(sched_getcpu() == sender_cpu, "sender remains pinned");
    while (!atomic_load_explicit(&s->ready, memory_order_acquire) ||
           !atomic_load_explicit(&s->work, memory_order_acquire))
        until(now() + 1000000);
    const uint64_t start = now() + PERIOD_NS;
    uint64_t work_start = 0, work_end = 0, work_clock_start = 0, work_clock_end = 0;
    for (unsigned i = 0; i < TOTAL; ++i) {
        struct sample *sample = &s->samples[i];
        struct message message = {i, UINT64_C(0x58d107acbf40) ^ i};
        sample->target = start + (uint64_t)i * PERIOD_NS;
        until(sample->target);
        if (i == WARM) {
            work_clock_start = now();
            work_start = atomic_load_explicit(&s->work, memory_order_acquire);
        }
        sample->announced = atomic_load_explicit(&s->ready, memory_order_acquire) == i + 1;
        sample->sent = now();
        require(write(fd[1], &message, sizeof(message)) == sizeof(message), "one pipe write");
        if (i == TOTAL - 1) {
            work_end = atomic_load_explicit(&s->work, memory_order_acquire);
            work_clock_end = now();
        }
    }
    close(fd[1]);
    wait_child(receiver);
    atomic_store_explicit(&s->stop, 1, memory_order_release);
    wait_child(worker);
    require(work_end > work_start && s->checksum && work_clock_end > work_clock_start,
            "competitor made progress");
    printf("LAT_TRIAL rep=%d policy=%d messages=%d work_blocks=%" PRIu64 " work_ns=%" PRIu64
           " checksum=%" PRIu64 "\n", rep, policy, SAMPLES, work_end - work_start,
           work_clock_end - work_clock_start, s->checksum);
    for (unsigned i = WARM; i < TOTAL; ++i) {
        const struct sample *sample = &s->samples[i];
        require(sample->received >= sample->sent && sample->sent >= sample->target, "timestamps");
        printf("LAT_SAMPLE rep=%d policy=%d seq=%u latency=%" PRIu64 " sender_late=%" PRIu64
               " announced=%u\n", rep, policy, i - WARM, sample->received - sample->sent,
               sample->sent - sample->target, sample->announced);
    }
    munmap(s, sizeof(*s));
}

int main(void) {
    cpu_set_t mask;
    CPU_ZERO(&mask);
    require(sched_getaffinity(0, sizeof(mask), &mask) == 0, "available CPUs");
    int cpus[2], count = 0;
    for (int cpu = 0; cpu < CPU_SETSIZE && count < 2; ++cpu)
        if (CPU_ISSET(cpu, &mask))
            cpus[count++] = cpu;
    require(count == 2, "two CPUs");
    pin(cpus[1]);
    set_policy(SCHED_OTHER);
    printf("LAT_META receiver=%d competitor=%d sender=%d period=%d warm=%d\n",
           cpus[0], cpus[0], cpus[1], PERIOD_NS, WARM);
    fflush(stdout);
    for (int rep = 1; rep <= 3; ++rep) {
        trial(rep, rep % 2 ? SCHED_OTHER : SCHED_BATCH, cpus[0], cpus[1]);
        trial(rep, rep % 2 ? SCHED_BATCH : SCHED_OTHER, cpus[0], cpus[1]);
    }
    puts("LAT_DONE");
    return 0;
}
