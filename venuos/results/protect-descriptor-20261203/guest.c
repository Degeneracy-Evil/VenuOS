#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

__attribute__((noinline)) static void begin_window(void) {
    __asm__ __volatile__(".globl pte_begin\npte_begin: .word 0x5a100013" ::: "memory");
}
__attribute__((noinline)) static void end_window(void) {
    __asm__ __volatile__(".globl pte_end\npte_end: .word 0x5a200013" ::: "memory");
}
static void require(int ok,const char *op) {
    if (!ok) { fprintf(stderr,"PTE_CHECK_FAILED %s errno=%d\n",op,errno); exit(1); }
}
int main(int argc,char **argv) {
    require(argc==2,"usage: calibration|official");
    if (!strcmp(argv[1],"calibration")) {
        const size_t bytes=16*4096;
        unsigned char *p=mmap(NULL,bytes,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
        require(p!=MAP_FAILED,"mmap");
        for (size_t i=0;i<bytes;i+=4096) p[i]=(unsigned char)(i/4096+1);
        begin_window();
        for (size_t i=0;i<4;i++) {
            require(syscall(SYS_mprotect,p,bytes,PROT_READ)==0,"revoke");
            require(syscall(SYS_mprotect,p,bytes,PROT_READ|PROT_WRITE)==0,"grant");
        }
        end_window();
        for (size_t i=0;i<bytes;i+=4096) {
            require(p[i]==i/4096+1,"contents");
            p[i]+=20;
            require(p[i]==i/4096+21,"write");
        }
        require(munmap(p,bytes)==0,"munmap");
        puts("PTE_CALIBRATION_OK");
    } else if (!strcmp(argv[1],"official")) {
        begin_window();
        int status=system("sh /glibc/buildstorm_testcode.sh");
        end_window();
        require(WIFEXITED(status) && WEXITSTATUS(status)==0,"BuildStorm");
        puts("PTE_OFFICIAL_OK");
    } else require(0,"mode");
    return 0;
}
