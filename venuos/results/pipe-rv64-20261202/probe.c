#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <limits.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { LIFE = 256, PINGS = 256, BLOCK = 4096, MAX_STREAM = 1024 * 1024 };
static unsigned char source[MAX_STREAM];
static unsigned char *received;

static void check(int ok, const char *reason) {
    if (!ok) {
        fprintf(stderr, "PIPE_FAIL %s errno=%d\n", reason, errno);
        _exit(1);
    }
}

static uint64_t now(void) {
    struct timespec t;
    check(clock_gettime(CLOCK_MONOTONIC, &t) == 0, "clock");
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + t.tv_nsec;
}

static void pin(int cpu) {
    cpu_set_t mask;
    CPU_ZERO(&mask);
    CPU_SET(cpu, &mask);
    check(!sched_setaffinity(0, sizeof(mask), &mask), "set affinity");
    CPU_ZERO(&mask);
    check(!sched_getaffinity(0, sizeof(mask), &mask) && CPU_COUNT(&mask) == 1 &&
          CPU_ISSET(cpu, &mask), "get affinity");
    for (int i = 0; i < 1000 && sched_getcpu() != cpu; ++i)
        sched_yield();
    check(sched_getcpu() == cpu, "current CPU");
}

static void makepipe(int fd[2], int flags) { check(!pipe2(fd, flags), "pipe2"); }
static void shut(int fd) { check(!close(fd), "close"); }

static ssize_t io(int writing, int fd, unsigned char *buf, size_t len) {
    ssize_t n;
    do { n = writing ? write(fd, buf, len) : read(fd, buf, len); }
    while (n < 0 && errno == EINTR);
    return n;
}

static void transfer(int writing, int fd, unsigned char *buf, size_t len) {
    while (len) {
        ssize_t n = io(writing, fd, buf, len);
        check(n > 0, writing ? "write data" : "read data");
        len -= (size_t)n;
        buf += n;
    }
}

/* Reuse translation-recovery's byte request/readiness protocol. */
static void send_byte(int fd, unsigned char value) { transfer(1, fd, &value, 1); }
static unsigned char get_byte(int fd) {
    unsigned char value;
    transfer(0, fd, &value, 1);
    return value;
}
static void eof(int fd) {
    unsigned char unused;
    check(io(0, fd, &unused, 1) == 0, "EOF");
}
static pid_t spawn(void) {
    pid_t pid = fork();
    check(pid >= 0, "fork");
    return pid;
}
static void join(pid_t pid) {
    int status;
    pid_t result;
    do { result = waitpid(pid, &status, 0); } while (result < 0 && errno == EINTR);
    check(result == pid && WIFEXITED(status) && WEXITSTATUS(status) == 0, "child status");
}

static void row(const char *name, int operations, size_t bytes, uint64_t start, uint64_t stop) {
    check(stop > start, "positive duration");
    printf("PIPE_ROW name=%s operations=%d bytes=%zu ns=%" PRIu64 "\n",
           name, operations, bytes, stop - start);
}

static void lifecycle(int use) {
    uint64_t start = now();
    for (unsigned i = 0; i < LIFE; ++i) {
        int pipefd[2];
        makepipe(pipefd, O_CLOEXEC);
        if (use) {
            send_byte(pipefd[1], i);
            check(get_byte(pipefd[0]) == (unsigned char)i, "first byte");
        }
        shut(pipefd[0]);
        shut(pipefd[1]);
    }
    row(use ? "first_byte" : "empty", LIFE, use ? LIFE : 0, start, now());
}

static void peer_run(const char *name, size_t length, int peer_cpu) {
    int request[2], reply[2];
    makepipe(request, O_CLOEXEC);
    makepipe(reply, O_CLOEXEC);
    pid_t child = spawn();
    if (!child) {
        shut(request[1]);
        shut(reply[0]);
        pin(peer_cpu);
        send_byte(reply[1], 0x7a);
        if (!length) {
            for (unsigned i = 0; i < PINGS; ++i)
                send_byte(reply[1], get_byte(request[0]));
        } else {
            check(get_byte(request[0]) == 1, "stream start");
            for (size_t i = 0; i < length; i += BLOCK)
                transfer(1, reply[1], source + i, BLOCK);
        }
        shut(reply[1]);
        shut(request[0]);
        _exit(0);
    }
    shut(request[0]);
    shut(reply[1]);
    check(get_byte(reply[0]) == 0x7a, "peer ready");
    uint64_t start = now();
    if (!length) {
        for (unsigned i = 0; i < PINGS; ++i) {
            send_byte(request[1], i);
            check(get_byte(reply[0]) == (unsigned char)i, "echo data");
        }
    } else {
        send_byte(request[1], 1);
        for (size_t i = 0; i < length; i += BLOCK)
            transfer(0, reply[0], received + i, BLOCK);
    }
    uint64_t stop = now();
    shut(request[1]);
    eof(reply[0]);
    shut(reply[0]);
    join(child);
    check(!length || !memcmp(source, received, length), "stream checksum");
    row(name, length ? 1 : PINGS, length ? length : 2 * PINGS, start, stop);
}

static void nonblock_contract(void) {
    int p[2];
    unsigned char record[PIPE_BUF], out[PIPE_BUF];
    memset(record, 0x6c, sizeof(record));
    makepipe(p, O_CLOEXEC | O_NONBLOCK);
    int capacity = fcntl(p[0], F_GETPIPE_SZ);
    check(capacity >= PIPE_BUF && capacity <= MAX_STREAM && capacity % PIPE_BUF == 0, "pipe capacity");
    check((fcntl(p[0], F_GETFL) & O_NONBLOCK) && (fcntl(p[1], F_GETFD) & FD_CLOEXEC), "pipe flags");
    check(io(0, p[0], out, 1) == -1 && errno == EAGAIN, "empty read EAGAIN");
    for (int bytes = 0; bytes < capacity; bytes += PIPE_BUF)
        check(io(1, p[1], record, sizeof(record)) == PIPE_BUF, "fill atomic record");
    check(io(1, p[1], record, 1) == -1 && errno == EAGAIN, "full write EAGAIN");
    check(get_byte(p[0]) == 0x6c, "make partial space");
    memset(record, 0xff, sizeof(record));
    check(io(1, p[1], record, PIPE_BUF) == -1 && errno == EAGAIN, "partial capacity atomic EAGAIN");
    shut(p[1]);
    int total = 0;
    ssize_t n;
    while ((n = io(0, p[0], out, sizeof(out))) > 0) {
        for (ssize_t i = 0; i < n; ++i) check(out[i] == 0x6c, "atomic EAGAIN contents");
        total += n;
    }
    check(n == 0 && total == capacity - 1, "exact contents then EOF");
    shut(p[0]);
    printf("PIPE_CONTRACT nonblock_atomic_eof capacity=%d pipe_buf=%d\n", capacity, PIPE_BUF);
}

static void atomic_writers(int first_cpu, int second_cpu) {
    enum { RECORDS = 16 };
    int p[2], gate[2];
    makepipe(p, 0);
    makepipe(gate, 0);
    pid_t children[2];
    for (int id = 0; id < 2; ++id) {
        children[id] = spawn();
        if (!children[id]) {
            unsigned char record[PIPE_BUF];
            shut(p[0]); shut(gate[1]);
            pin(id ? second_cpu : first_cpu);
            (void)get_byte(gate[0]);
            for (int sequence = 0; sequence < RECORDS; ++sequence) {
                memset(record, id * RECORDS + sequence, sizeof(record));
                check(io(1, p[1], record, PIPE_BUF) == PIPE_BUF, "atomic blocking write");
            }
            _exit(0);
        }
    }
    shut(p[1]); shut(gate[0]);
    send_byte(gate[1], 1); send_byte(gate[1], 1); shut(gate[1]);
    int next[2] = {0, 0};
    for (int i = 0; i < 2 * RECORDS; ++i) {
        unsigned char record[PIPE_BUF];
        transfer(0, p[0], record, sizeof(record));
        unsigned value = record[0], id = value / RECORDS;
        check(id < 2 && value % RECORDS == (unsigned)next[id]++, "record sequence");
        for (size_t j = 1; j < sizeof(record); ++j) check(record[j] == value, "atomic contents");
    }
    check(next[0] == RECORDS && next[1] == RECORDS, "record counts");
    eof(p[0]); shut(p[0]);
    join(children[0]); join(children[1]);
    puts("PIPE_CONTRACT two_atomic_writers");
}

static void exec_contract(const char *self) {
    int p[2];
    makepipe(p, O_CLOEXEC);
    pid_t child = spawn();
    if (!child) {
        char inherited[24];
        check(p[1] > 2 && dup2(p[1], STDOUT_FILENO) == STDOUT_FILENO, "dup stdout");
        snprintf(inherited, sizeof(inherited), "%d", p[1]);
        execl(self, self, "--exec-child", inherited, (char *)NULL);
        _exit(2);
    }
    shut(p[1]);
    check(get_byte(p[0]) == 0xad, "exec stdout");
    eof(p[0]); shut(p[0]); join(child);
    puts("PIPE_CONTRACT fork_dup_exec_cloexec");
}

int main(int argc, char **argv) {
    if (argc == 3 && !strcmp(argv[1], "--exec-child")) {
        check(fcntl(atoi(argv[2]), F_GETFD) == -1 && errno == EBADF, "close-on-exec");
        send_byte(STDOUT_FILENO, 0xad);
        return 0;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    cpu_set_t allowed;
    check(!sched_getaffinity(0, sizeof(allowed), &allowed), "allowed CPUs");
    int cpus[2], count = 0;
    for (int i = 0; i < CPU_SETSIZE && count < 2; ++i)
        if (CPU_ISSET(i, &allowed)) cpus[count++] = i;
    check(count == 2, "two guest CPUs");
    pin(cpus[0]);
    /* Prefault shared destination to exclude fork COW from timed pipe reads. */
    received = mmap(NULL, MAX_STREAM, PROT_READ | PROT_WRITE,
                    MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    check(received != MAP_FAILED, "stream receive buffer");
    for (size_t i = 0; i < sizeof(source); ++i)
        source[i] = (unsigned char)(i + (i >> 7) + 17 * (i >> 13));
    printf("PIPE_META parent=%d cross=%d chunk=%d\n", cpus[0], cpus[1], BLOCK);
    nonblock_contract();
    atomic_writers(cpus[0], cpus[1]);
    exec_contract(argv[0]);
    lifecycle(0);
    lifecycle(1);
    peer_run("ping_same", 0, cpus[0]);
    peer_run("ping_cross", 0, cpus[1]);
    memset(received, 0xa4, MAX_STREAM);
    peer_run("stream64k", 65536, cpus[1]);
    memset(received, 0xa4, MAX_STREAM);
    peer_run("stream1m", MAX_STREAM, cpus[1]);
    puts("PIPE_DONE");
    return 0;
}
