#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/inotify.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static const char directory[] = "/root/inotify-work/first/second/third";
static const char file[] = "/root/inotify-work/first/second/third/data";
static const char alias[] = "/root/inotify-work/file-link";
static const char fifo[] = "/root/inotify-work/first/second/third/fifo";
static unsigned char buffer[8192] __attribute__((aligned(16)));
enum { WRITES = 4096, CLOSES = 1024, TRIALS = 5 };

static void require(int ok, const char *label) {
    if (!ok) {
        fprintf(stderr, "NOTIFY_FAIL %s errno=%d\n", label, errno);
        exit(1);
    }
}

static uint64_t timestamp(void) {
    struct timespec now;
    require(clock_gettime(CLOCK_MONOTONIC, &now) == 0, "clock");
    return (uint64_t)now.tv_sec * 1000000000 + now.tv_nsec;
}

static void setup(void) {
    const char *paths[] = {"/root/inotify-work","/root/inotify-work/first",
                           "/root/inotify-work/first/second", directory};
    for (size_t i = 0; i < sizeof paths / sizeof paths[0]; i++)
        require(mkdir(paths[i], 0700) == 0 || errno == EEXIST, "mkdir");
    struct statfs fs;
    require(statfs(directory, &fs) == 0 && fs.f_type == 0xef53, "official ext4");
    int fd = open(file, O_CREAT | O_TRUNC | O_RDWR, 0600);
    require(fd >= 0, "prepare data fd");
    char warm[WRITES * 8];
    memset(warm, 'k', sizeof warm);
    require(write(fd, warm, sizeof warm) == sizeof warm, "preallocate data");
    require(close(fd) == 0, "prepare close");
}

static void timed(const char *prefix) {
    int fd = open(file, O_RDWR);
    require(fd >= 0, "timed fd");
    const char data[8] = "message";
    for (unsigned round = 0; round < TRIALS; round++) {
        require(lseek(fd, 0, SEEK_SET) == 0, "rewind");
        uint64_t start = timestamp();
        for (unsigned i = 0; i < WRITES; i++)
            require(write(fd, data, sizeof data) == sizeof data, "timed write");
        uint64_t elapsed = timestamp() - start;
        char check[sizeof data];
        require(pread(fd, check, sizeof check, (WRITES - 1) * sizeof data) == sizeof check && memcmp(check, data, sizeof data) == 0, "last write");
        printf("%sWRITE_ROUND %u %llu\n", prefix, round, (unsigned long long)elapsed);
        start = timestamp();
        for (unsigned i = 0; i < CLOSES; i++) {
            int copy = dup(fd);
            require(copy >= 0 && close(copy) == 0, "timed writable dup close");
        }
        elapsed = timestamp() - start;
        printf("%sCLOSE_ROUND %u %llu\n", prefix, round, (unsigned long long)elapsed);
    }
    require(close(fd) == 0, "timed final close");
    printf("%sNOTIFY_TIMED_OK\n", prefix);
}

struct expected { int wd; unsigned mask; const char *name; };

static void drain(int notify, const struct expected *expect, size_t count) {
    unsigned char seen[16] = {0};
    require(count <= sizeof seen, "bounded expectation");
    size_t total = 0;
    for (;;) {
        ssize_t bytes = read(notify, buffer, sizeof buffer);
        if (bytes == -1 && errno == EAGAIN) break;
        require(bytes > 0, "read event");
        size_t cursor = 0;
        while (cursor < (size_t)bytes) {
            require(sizeof(struct inotify_event) <= (size_t)bytes - cursor, "event header");
            struct inotify_event *event = (void *)(buffer + cursor);
            require(event->cookie == 0 && event->len <= (size_t)bytes - cursor - sizeof *event, "event length");
            const char *name = event->len ? event->name : "";
            if (event->len) require(memchr(name, 0, event->len) != NULL, "event name padded");
            size_t found = count;
            for (size_t i = 0; i < count; i++) {
                if (!seen[i] && event->wd == expect[i].wd && event->mask == expect[i].mask &&
                    strcmp(name, expect[i].name) == 0) {
                    found = i;
                    break;
                }
            }
            if (found == count)
                fprintf(stderr, "unexpected event wd=%d mask=%x name=%s total=%zu expected=%zu\n", event->wd, event->mask, name, total, count);
            require(found < count, "event identity, mask or name");
            seen[found] = 1; total++;
            cursor += sizeof *event + event->len;
        }
    }
    require(total == count, "event count");
}

static void byte_send(int fd) {
    require(write(fd, "!", 1) == 1, "sync send");
}

static void byte_wait(int fd) {
    char c;
    require(read(fd, &c, 1) == 1 && c == '!', "sync receive");
}

static void ordered_registration(void) {
    int notify = inotify_init1(IN_NONBLOCK);
    int writer = open(file, O_WRONLY);
    int ready[2], next[2];
    require(notify >= 0 && writer >= 0 && pipe(ready) == 0 && pipe(next) == 0, "registration pipes");
    pid_t child = fork();
    require(child >= 0, "registration fork");
    if (child == 0) {
        int wd = inotify_add_watch(notify, file, IN_MODIFY);
        require(wd >= 0, "register from child");
        byte_send(ready[1]);
        byte_wait(next[0]);
        drain(notify, (struct expected[]){{wd, IN_MODIFY, ""}}, 1);
        require(inotify_rm_watch(notify, wd) == 0, "remove from child");
        drain(notify, (struct expected[]){{wd, IN_IGNORED, ""}}, 1);
        byte_send(ready[1]);
        byte_wait(next[0]);
        drain(notify, NULL, 0);
        _exit(0);
    }
    byte_wait(ready[0]);
    require(write(writer, "A", 1) == 1, "write after registered");
    byte_send(next[1]);
    byte_wait(ready[0]);
    require(write(writer, "B", 1) == 1, "write after removed");
    byte_send(next[1]);
    int status;
    require(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 0, "registration child");
    require(close(writer) == 0 && close(notify) == 0, "registration close");
    for (int i = 0; i < 2; i++)
        require(close(ready[i]) == 0 && close(next[i]) == 0, "registration pipes close");
    puts("NOTIFY_ORDERED_REGISTRATION_OK");
}

static void semantics(void) {
    require(symlink(file, alias) == 0, "symlink alias");
    int first = inotify_init1(IN_NONBLOCK);
    int second = inotify_init1(IN_NONBLOCK);
    require(first >= 0 && second >= 0, "create instances");
    const unsigned mask = IN_MODIFY | IN_CLOSE_WRITE;
    int watch = inotify_add_watch(first, file, mask);
    int parent = inotify_add_watch(first, directory, mask);
    int other = inotify_add_watch(second, alias, mask);
    require(watch >= 0 && parent >= 0 && watch != parent && other >= 0, "register file, directory and alias");
    int fd = open(alias, O_WRONLY);
    require(fd >= 0, "open alias");
    require(write(fd, "", 0) == 0, "zero write");
    drain(first, NULL, 0); drain(second, NULL, 0);
    require(write(fd, "n", 1) == 1, "successful write");
    drain(first, (struct expected[]){{watch, IN_MODIFY, ""}, {parent, IN_MODIFY, "data"}}, 2);
    drain(second, (struct expected[]){{other, IN_MODIFY, ""}}, 1);
    int copy = dup(fd);
    require(copy >= 0 && close(copy) == 0, "close dup");
    drain(first, (struct expected[]){{watch, IN_CLOSE_WRITE, ""}, {parent, IN_CLOSE_WRITE, "data"}}, 2);
    drain(second, (struct expected[]){{other, IN_CLOSE_WRITE, ""}}, 1);
    require(inotify_rm_watch(first, watch) == 0, "remove exact watch");
    drain(first, (struct expected[]){{watch, IN_IGNORED, ""}}, 1);
    require(close(fd) == 0, "final close");
    drain(first, (struct expected[]){{parent, IN_CLOSE_WRITE, "data"}}, 1);
    drain(second, (struct expected[]){{other, IN_CLOSE_WRITE, ""}}, 1);
    require(close(second) == 0, "drop second instance");
    require(mkfifo(fifo, 0600) == 0, "make FIFO");
    int fifo_watch = inotify_add_watch(first, fifo, mask);
    int reader = open(fifo, O_RDONLY | O_NONBLOCK);
    int writer = open(fifo, O_WRONLY);
    require(fifo_watch >= 0 && reader >= 0 && writer >= 0, "open watched FIFO");
    char c;
    require(write(writer, "F", 1) == 1 && read(reader, &c, 1) == 1 && c == 'F', "FIFO exchange");
    drain(first, (struct expected[]){{fifo_watch, IN_MODIFY, ""}, {parent, IN_MODIFY, "fifo"}}, 2);
    require(close(writer) == 0 && close(reader) == 0, "close watched FIFO");
    drain(first, (struct expected[]){{fifo_watch, IN_CLOSE_WRITE, ""}, {parent, IN_CLOSE_WRITE, "fifo"}}, 2);
    require(close(first) == 0, "drop last live instance");
    fd = open(file, O_WRONLY);
    require(fd >= 0 && write(fd, "z", 1) == 1 && close(fd) == 0, "write after last instance");
    puts("NOTIFY_REGULAR_PARENT_ALIAS_IGNORED_FIFO_OK");
    ordered_registration();
}

int main(int argc, char **argv) {
    require(argc == 2, "select timed or semantic");
    setup();
    if (strcmp(argv[1], "timed") == 0) timed("");
    else if (strcmp(argv[1], "ignored") == 0) {
        int notify = inotify_init1(IN_NONBLOCK);
        require(notify >= 0 && inotify_add_watch(notify, file, IN_ATTRIB) >= 0, "uninterested mask");
        timed("IGNORED_");
        drain(notify, NULL, 0);
        require(close(notify) == 0, "close uninterested instance");
    }
    else if (strcmp(argv[1], "semantics") == 0) semantics();
    else require(0, "unknown scenario");
    return 0;
}
