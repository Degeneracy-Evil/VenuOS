#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <dlfcn.h>
#include <stdlib.h>

struct probe_pair { int64_t key; uint64_t value; };
int main(void)
{
    struct probe_pair pairs[] = {{3,0}, {4,0}, {5,0}, {9,0}, {10,0}};
    long rc = syscall(258, pairs, 5, 0, (void *)0, 0);
    printf("HWPROBE rc=%ld", rc);
    for (unsigned i = 0; i < 5; i++)
        printf(" key=%ld:value=%llu", (long)pairs[i].key, (unsigned long long)pairs[i].value);
    puts("");
    void *resolved = dlsym(RTLD_DEFAULT, "memcpy");
    Dl_info info = {0};
    if (!resolved || !dladdr(resolved, &info)) return 2;
    printf("MEMCPY library=%s offset=0x%lx\n", info.dli_fname,
           (unsigned long)((uintptr_t)resolved - (uintptr_t)info.dli_fbase));
    void *(*copy)(void *, const void *, size_t) = resolved;
    static unsigned char src[8192], dst[8192];
    const size_t lengths[] = {0,1,7,8,15,16,63,64,127,128,129,255,256,1023,1024,4095,4096};
    for (unsigned i=0; i<sizeof(src); i++) src[i]=(unsigned char)(i*71+13);
    unsigned cases=0;
    for (unsigned a=0; a<8; a++) for (unsigned b=0; b<8; b++)
        for (unsigned n=0; n<sizeof(lengths)/sizeof(lengths[0]); n++) {
            memset(dst, 0xd3, sizeof(dst));
            size_t len=lengths[n], off=32+b;
            if (copy(dst+off, src+32+a, len) != dst+off) return 3;
            if (memcmp(dst+off,src+32+a,len)) return 4;
            for (unsigned j=0; j<off; j++) if(dst[j]!=0xd3) return 5;
            for (unsigned j=off+len; j<sizeof(dst); j++) if(dst[j]!=0xd3) return 6;
            cases++;
        }
    printf("USER_IFUNC_PROBE_PASS cases=%u\n", cases);
    return 0;
}
