#define _GNU_SOURCE
#include <sys/stat.h>
#ifndef STATX_TYPE
#include <linux/stat.h>
#endif
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>

int main(void) {
    static const struct { const char *path; int flags; unsigned type; } cases[] = {
        {"/statx-template",0,S_IFREG},
        {"/statx-template-link",AT_SYMLINK_NOFOLLOW,S_IFLNK},
        {"/statx-template-link",0,S_IFREG}
    };
    for (unsigned i=0;i<sizeof(cases)/sizeof(*cases);i++) {
        struct statx st;
        memset(&st, 0xa5, sizeof(st));
        if (syscall(SYS_statx, AT_FDCWD, cases[i].path, cases[i].flags, STATX_BASIC_STATS, &st) ||
            !(st.stx_mask & STATX_TYPE) || (st.stx_mode & S_IFMT)!=cases[i].type ||
            (cases[i].type==S_IFREG && (st.stx_size!=10003 || (st.stx_mode & 0777)!=0641))) {
            fprintf(stderr,"FAIL: unexpected template metadata for record %u\n",i);
            return 1;
        }
        printf("STATX_WIRE %u ",i);
        const unsigned char *bytes=(const unsigned char *)&st;
        for (size_t n=0;n<sizeof(st);n++) printf("%02x",bytes[n]);
        putchar('\n');
    }
    puts("WIRE_OK");
    return 0;
}
