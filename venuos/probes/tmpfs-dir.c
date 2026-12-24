#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { dprintf(2, "FAIL %d %s errno=%d\n", __LINE__, #expr, errno); _exit(1); } } while (0)
static void check_parent(const char *dir, const char *parent)
{
    struct stat st;
    CHECK(stat(parent, &st) == 0 && st.st_nlink == 3);
    DIR *d = opendir(dir);
    CHECK(d);
    int found = 0;
    struct dirent *de;
    while ((de = readdir(d))) {
        if (!strcmp(de->d_name, "..")) {
            CHECK(de->d_ino == st.st_ino);
            found++;
        }
    }
    CHECK(found == 1 && closedir(d) == 0);
}

int main(void)
{
    CHECK(chdir("/tmp") == 0);
    CHECK(mkdir("a", 0700) == 0 && mkdir("b", 0700) == 0);
    CHECK(mkdir("a/d", 0700) == 0);
    CHECK(rename("a/d", "b/d") == 0);
    check_parent("b/d", "b");
    CHECK(close(creat("a/f", 0600)) == 0);
    CHECK(syscall(SYS_renameat2, AT_FDCWD, "a/f", AT_FDCWD, "b/d", 2) == 0);
    check_parent("a/f", "a");
    CHECK(unlink("b/d") == 0);
    int fd = open("a/f", O_DIRECTORY | O_RDONLY);
    CHECK(fd >= 0 && mkdir("b/r", 0700) == 0);
    CHECK(rename("b/r", "a/f") == 0);
    check_parent("a/f", "a");
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && st.st_nlink == 0);
    char buf[1024];
    CHECK(syscall(SYS_getdents64, fd, buf, sizeof buf) == -1 && errno == ENOENT);
    CHECK(openat(fd, "gone", O_CREAT | O_RDWR, 0600) == -1 && errno == ENOENT);
    CHECK(symlinkat("file", fd, "link") == -1 && errno == ENOENT);
    CHECK(close(fd) == 0);
    CHECK(rmdir("a/f") == 0 && rmdir("a") == 0 && rmdir("b") == 0);
    puts("PASS tmpfs move, exchange, replacement, dead directory and link counts");
    return 0;
}
