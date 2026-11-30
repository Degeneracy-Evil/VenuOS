#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>

enum { MAP_CREATE = 0, MAP_LOOKUP = 1, MAP_PERCPU_ARRAY = 6 };

/* Linux bpf_attr prefixes; unused trailing fields are implicitly zero. */
struct create_attr {
    uint32_t type, key_size, value_size, max_entries, flags;
};
struct lookup_attr {
    uint32_t fd, pad;
    uint64_t key, value, flags;
};

static int fail(const char *message) {
    fprintf(stderr, "BPF_PERCPU_READ_FAIL: %s (errno=%d)\n", message, errno);
    return 1;
}

int main(void) {
    long cpus = sysconf(_SC_NPROCESSORS_CONF);
    if (cpus < 2 || cpus > 4096) return fail("requires multiple configured CPUs");
    struct create_attr create = {MAP_PERCPU_ARRAY, sizeof(uint32_t), 3, 1, 0};
    int fd = (int)syscall(SYS_bpf, MAP_CREATE, &create, sizeof(create));
    if (fd < 0) return fail("create per-CPU array");
    size_t size = (size_t)cpus * 8;
    unsigned char *values = malloc(size + 8);
    if (!values) { close(fd); return fail("allocate read buffer"); }
    memset(values, 0xa5, size + 8);
    uint32_t key = 0;
    struct lookup_attr lookup = {(uint32_t)fd, 0, (uintptr_t)&key, (uintptr_t)values, 0};
    int result = 0;
    if (syscall(SYS_bpf, MAP_LOOKUP, &lookup, sizeof(lookup)) != 0) {
        result = fail("read per-CPU array");
        goto done;
    }
    /* An old current-CPU-only copy leaves the other slots and padding at a5. */
    for (size_t i = 0; i < size; i++) {
        if (values[i] != 0) { result = fail("CPU slot or padding was not copied"); goto done; }
    }
    for (size_t i = size; i < size + 8; i++) {
        if (values[i] != 0xa5) { result = fail("copy exceeded per-CPU value size"); goto done; }
    }
    key = 1;
    memset(values, 0xa5, size + 8);
    errno = 0;
    if (syscall(SYS_bpf, MAP_LOOKUP, &lookup, sizeof(lookup)) != -1 || errno != ENOENT) {
        result = fail("missing array element must return ENOENT"); goto done;
    }
    for (size_t i = 0; i < size + 8; i++) {
        if (values[i] != 0xa5) { result = fail("failed lookup changed output"); goto done; }
    }
    key = 0;
    lookup.flags = 4; /* BPF_F_LOCK: per-CPU arrays cannot contain a BPF spin lock. */
    errno = 0;
    if (syscall(SYS_bpf, MAP_LOOKUP, &lookup, sizeof(lookup)) != -1 || errno != EINVAL) {
        result = fail("per-CPU array must reject BPF_F_LOCK"); goto done;
    }
    lookup.flags = 0;
    lookup.value = 0;
    errno = 0;
    if (syscall(SYS_bpf, MAP_LOOKUP, &lookup, sizeof(lookup)) != -1 || errno != EFAULT) {
        result = fail("invalid output must return EFAULT"); goto done;
    }
    printf("BPF_PERCPU_READ_PASS slots=%ld value_size=3 stride=8\n", cpus);
done:
    free(values);
    close(fd);
    return result;
}
