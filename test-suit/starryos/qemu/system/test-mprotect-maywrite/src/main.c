/*
 * test-mprotect-maywrite
 *
 * Linux gives every mapping the full `VM_MAYREAD|VM_MAYWRITE|VM_MAYEXEC`
 * envelope when it is created, so a later mprotect may widen the protection.
 * Two consequences are covered here:
 *
 * 1. The text segment of the running executable may be made writable. glibc
 *    relies on this for binaries carrying text relocations (rustup does):
 *    the loader makes the read-only segment writable, patches it and restores
 *    PROT_READ|PROT_EXEC. StarryOS used to reject the mprotect, which made any
 *    rustup/doc-driven toolchain unusable.
 * 2. A MAP_PRIVATE mapping of a file opened read-only may be made writable.
 *    Writes stay copy-on-write, so the file must keep its original bytes.
 */

#define _GNU_SOURCE
#include "test_framework.h"

#include <fcntl.h>
#include <sys/mman.h>
#include <unistd.h>

static long page_size;

static int text_probe(void)
{
    return 42;
}

static void test_text_segment_may_become_writable(void)
{
    long page = page_size;
    unsigned char *text =
        (unsigned char *)((unsigned long)(void *)text_probe & ~(unsigned long)(page - 1));

    /* glibc adds PROT_WRITE to the segment's own protection, which keeps
     * PROT_EXEC: the loader keeps executing while the segment is writable. */
    CHECK_RET(mprotect(text, (size_t)page, PROT_READ | PROT_WRITE | PROT_EXEC), 0,
              "mprotect(PROT_READ|PROT_WRITE|PROT_EXEC) on the read-only text segment");

    /* Write the existing byte back: it takes the private write fault without
     * changing the instruction stream. */
    unsigned char original = text[0];
    text[0] = original;

    CHECK_RET(mprotect(text, (size_t)page, PROT_READ | PROT_EXEC), 0,
              "mprotect(PROT_READ|PROT_EXEC) restores the text segment");
    CHECK(text_probe() == 42, "text segment still executes after the round trip");
}

static void test_private_mapping_of_read_only_fd(void)
{
    const char *path = "/tmp/test-mprotect-maywrite.txt";
    const char sample[] = "0123456789abcdef";
    const size_t len = sizeof(sample);

    int fd = open(path, O_CREAT | O_TRUNC | O_WRONLY, 0644);
    CHECK(fd >= 0, "create backing file");
    if (fd < 0) {
        return;
    }
    CHECK(write(fd, sample, len) == (ssize_t)len, "fill backing file");
    close(fd);

    /* Reopen read-only: a private writable mapping must still be allowed. */
    fd = open(path, O_RDONLY);
    CHECK(fd >= 0, "reopen backing file read-only");
    if (fd < 0) {
        return;
    }
    void *map = mmap(NULL, len, PROT_READ, MAP_PRIVATE, fd, 0);
    CHECK(map != MAP_FAILED, "mmap(PROT_READ, MAP_PRIVATE) on a read-only fd");
    if (map == MAP_FAILED) {
        close(fd);
        return;
    }

    CHECK_RET(mprotect(map, len, PROT_READ | PROT_WRITE), 0,
              "mprotect(PROT_WRITE) on a private read-only-fd mapping");
    ((char *)map)[0] = 'X';
    CHECK(((char *)map)[0] == 'X', "private mapping accepts the write");

    CHECK_RET(munmap(map, len), 0, "munmap private mapping");
    close(fd);

    /* Copy-on-write: the file itself must be untouched. */
    fd = open(path, O_RDONLY);
    CHECK(fd >= 0, "reopen backing file to verify contents");
    if (fd >= 0) {
        char buf[32] = {0};
        CHECK(read(fd, buf, len) == (ssize_t)len, "read the backing file back");
        CHECK(buf[0] == sample[0], "MAP_PRIVATE write did not reach the file");
        close(fd);
    }
    unlink(path);
}

int main(void)
{
    page_size = sysconf(_SC_PAGESIZE);
    TEST_START("map_private_may_write (Linux VM_MAYWRITE envelope)");
    CHECK(page_size > 0, "sysconf(_SC_PAGESIZE)");
    if (page_size > 0) {
        test_text_segment_may_become_writable();
        test_private_mapping_of_read_only_fd();
    }
    TEST_DONE();
}
