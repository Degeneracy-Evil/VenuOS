#define _GNU_SOURCE
#include <elf.h>
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

extern const unsigned char venuos_interp_start[], venuos_interp_end[];

/* PT_INTERP owns dynamic relocation. The interpreter checks that the main
 * image's untouched BSS page was not eagerly populated by kernel loading. */
static int image(const char *path, const char *interpreter, int relocation)
{
    unsigned char bytes[4096] = {0};
    Elf64_Ehdr header = {0};
    Elf64_Ehdr *eh = &header;
    memcpy(eh->e_ident, ELFMAG, SELFMAG);
    eh->e_ident[EI_CLASS] = ELFCLASS64;
    eh->e_ident[EI_DATA] = ELFDATA2LSB;
    eh->e_ident[EI_VERSION] = EV_CURRENT;
    eh->e_type = ET_DYN;
    eh->e_machine = EM_RISCV;
    eh->e_version = EV_CURRENT;
    eh->e_entry = 0x200;
    eh->e_phoff = sizeof(*eh);
    eh->e_ehsize = sizeof(*eh);
    eh->e_phentsize = sizeof(Elf64_Phdr);
    Elf64_Phdr ph[3] = {0};
    ph[eh->e_phnum++] = (Elf64_Phdr){
        .p_type = PT_LOAD, .p_flags = PF_R | PF_W | PF_X,
        .p_filesz = sizeof(bytes), .p_memsz = 2 * sizeof(bytes), .p_align = 4096};
    if (interpreter) {
        size_t len = strlen(interpreter) + 1;
        memcpy(bytes + 0x300, interpreter, len);
        ph[eh->e_phnum++] = (Elf64_Phdr){
            .p_type = PT_INTERP, .p_offset = 0x300, .p_vaddr = 0x300,
            .p_filesz = len, .p_memsz = len, .p_align = 1};
    }
    if (relocation) {
        ph[eh->e_phnum++] = (Elf64_Phdr){
            .p_type = PT_DYNAMIC, .p_offset = 0x400, .p_vaddr = 0x400,
            .p_filesz = 4 * sizeof(Elf64_Dyn), .p_memsz = 4 * sizeof(Elf64_Dyn),
            .p_flags = PF_R | PF_W, .p_align = 8};
        Elf64_Dyn dynamic[] = {
            {.d_tag = DT_RELA, .d_un.d_ptr = 0x500},
            {.d_tag = DT_RELASZ, .d_un.d_val = sizeof(Elf64_Rela)},
            {.d_tag = DT_RELAENT, .d_un.d_val = sizeof(Elf64_Rela)},
            {.d_tag = DT_NULL}};
        Elf64_Rela rela = {.r_offset = 0x10000000,
                          .r_info = ELF64_R_INFO(0, R_RISCV_RELATIVE)};
        memcpy(bytes + 0x400, dynamic, sizeof(dynamic));
        memcpy(bytes + 0x500, &rela, sizeof(rela));
    }
    memcpy(bytes, eh, sizeof(*eh));
    memcpy(bytes + eh->e_phoff, ph, eh->e_phnum * sizeof(*ph));
    size_t code_size = (uintptr_t)venuos_interp_end - (uintptr_t)venuos_interp_start;
    if (code_size > 0x100)
        return -1;
    memcpy(bytes + 0x200, venuos_interp_start, code_size);
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0700);
    if (fd < 0)
        return -1;
    int failed = write(fd, bytes, sizeof(bytes)) != sizeof(bytes);
    if (close(fd))
        failed = 1;
    return failed ? -1 : 0;
}

static int run(const char *path, int at)
{
    pid_t child = fork();
    if (child < 0)
        return 1;
    if (!child) {
        char *argv[] = {(char *)path, NULL};
        char *envp[] = {NULL};
        if (at)
            syscall(SYS_execveat, AT_FDCWD, path, argv, envp, 0);
        else
            syscall(SYS_execve, path, argv, envp);
        fprintf(stderr, "exec %s at=%d errno=%d\n", path, at, errno);
        _exit(127);
    }
    int status = 0;
    if (waitpid(child, &status, 0) != child)
        return 1;
    printf("interpreter relocation path=%s at=%d status=%d\n", path, at, status);
    return !WIFEXITED(status) || WEXITSTATUS(status);
}

int main(void)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    alarm(30);
    const char *plain = "/tmp/venuos-interp-plain";
    const char *dynamic = "/tmp/venuos-interp-dynamic";
    const char *main_dynamic = "/tmp/venuos-main-dynamic";
    const char *interp_dynamic = "/tmp/venuos-main-interp";
    int failed = image(plain, NULL, 0) || image(dynamic, NULL, 1) ||
                 image(main_dynamic, plain, 1) || image(interp_dynamic, dynamic, 0);
    if (!failed) {
        for (int at = 0; at < 2; at++) {
            failed |= run(main_dynamic, at);
            failed |= run(interp_dynamic, at);
        }
    }
    unlink(plain);
    unlink(dynamic);
    unlink(main_dynamic);
    unlink(interp_dynamic);
    printf("VENUOS_ELF_INTERPRETER_%s\n", failed ? "FAILED" : "PASSED");
    return !!failed;
}
