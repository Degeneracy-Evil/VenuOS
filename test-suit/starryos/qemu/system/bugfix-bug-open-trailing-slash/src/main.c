/*
 * bug-open-trailing-slash: trailing slash on a non-directory path must fail
 * with ENOTDIR (POSIX requires that a path ending in '/' refers to a directory).
 *
 * Linux behavior:
 *   open("/tmp/regular_file/", O_RDONLY) → -1 ENOTDIR
 *
 * StarryOS bug: axfs-ng-vfs/path.rs:Components::parse_forward strips the
 *   trailing empty component (caused by the '/'); "foo/" becomes "foo" at the
 *   path layer. open() then sees just "foo", opens it as regular file, ignores
 *   the trailing-slash semantic.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#ifndef STATX_TYPE
#include <linux/stat.h>
#endif
#include <sys/syscall.h>
#include <unistd.h>

static int check_stat_path(const char *path, int flags, int expected_error,
                           mode_t expected_type)
{
    struct stat st;
    struct statx stx;
    errno = 0;
    int result = fstatat(AT_FDCWD, path, &st, flags);
    int stat_error = result == -1 ? errno : 0;
    if (stat_error != expected_error ||
        (!stat_error && (st.st_mode & S_IFMT) != expected_type)) {
        fprintf(stderr, "FAIL: fstatat(%s, %d) returned %d, errno %d\n",
                path, flags, result, stat_error);
        return 0;
    }
    errno = 0;
    result = syscall(SYS_statx, AT_FDCWD, path, flags, STATX_TYPE, &stx);
    int statx_error = result == -1 ? errno : 0;
    if (statx_error != expected_error ||
        (!statx_error && (!(stx.stx_mask & STATX_TYPE) ||
                          (stx.stx_mode & S_IFMT) != expected_type))) {
        fprintf(stderr, "FAIL: statx(%s, %d) returned %d, errno %d\n",
                path, flags, result, statx_error);
        return 0;
    }
    return 1;
}

int main(void)
{
    const char *file       = "/tmp/bug_trailing_slash_file";
    const char *file_slash = "/tmp/bug_trailing_slash_file/";
    const char *sym        = "/tmp/bug_trailing_slash_sym";
    const char *sym_slash  = "/tmp/bug_trailing_slash_sym/";
    unlink(sym); unlink(file);

    int fd0 = open(file, O_CREAT | O_WRONLY, 0644);
    if (fd0 < 0) { perror("setup"); return 1; }
    if (write(fd0, "x", 1) != 1 || close(fd0) != 0) { perror("write fixture"); return 1; }
    if (symlink(file, sym) != 0) { perror("setup sym"); return 1; }

    int ok = 1;

    errno = 0;
    int fd = open(file_slash, O_RDONLY);
    if (fd == -1 && errno == ENOTDIR) {
        printf("PASS: open(\"file/\", O_RDONLY) -> -1 ENOTDIR\n");
    } else {
        printf("FAIL: open(\"file/\", O_RDONLY) -> fd=%d errno=%d (%s); expected -1 ENOTDIR\n",
               fd, errno, strerror(errno));
        ok = 0;
    }
    if (fd >= 0) close(fd);

    errno = 0;
    fd = open(sym_slash, O_RDONLY);
    if (fd == -1 && errno == ENOTDIR) {
        printf("PASS: open(\"sym_to_file/\", O_RDONLY) -> -1 ENOTDIR\n");
    } else {
        printf("FAIL: open(\"sym_to_file/\", O_RDONLY) -> fd=%d errno=%d (%s); expected -1 ENOTDIR\n",
               fd, errno, strerror(errno));
        ok = 0;
    }
    if (fd >= 0) close(fd);

    ok &= check_stat_path(file_slash, 0, ENOTDIR, 0);
    ok &= check_stat_path(sym, AT_SYMLINK_NOFOLLOW, 0, S_IFLNK);
    ok &= check_stat_path(sym_slash, AT_SYMLINK_NOFOLLOW, ENOTDIR, 0);
    unlink(sym);
    if (symlink("/tmp", sym) != 0) { perror("setup directory symlink"); return 1; }
    ok &= check_stat_path(sym_slash, AT_SYMLINK_NOFOLLOW, 0, S_IFDIR);
    unlink(sym); unlink(file);
    return ok ? 0 : 1;
}
