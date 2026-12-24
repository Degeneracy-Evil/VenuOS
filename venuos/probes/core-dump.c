#define _GNU_SOURCE
#include <assert.h>
#include <elf.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

enum scenario { DISABLED, PRIVATE, SMALL, COLLISION, NOTES, STACK };

static void run(enum scenario scenario)
{
    struct rlimit core, fsize;
    assert(!getrlimit(RLIMIT_CORE, &core) && !getrlimit(RLIMIT_FSIZE, &fsize));
    core.rlim_cur = scenario == DISABLED ? 0 : scenario == NOTES ? 4096 : 8192;
    fsize.rlim_cur = scenario == SMALL ? 1024 : 65536;
    assert(!setrlimit(RLIMIT_CORE, &core) && !setrlimit(RLIMIT_FSIZE, &fsize));
    pid_t pid = fork();
    assert(pid >= 0);
    char path[64];
    snprintf(path, sizeof(path), "core.%d", pid ? pid : getpid());
    if (!pid) {
        struct rlimit inherited;
        assert(!getrlimit(RLIMIT_CORE, &inherited) && inherited.rlim_cur == core.rlim_cur);
        assert(!getrlimit(RLIMIT_FSIZE, &inherited) && inherited.rlim_cur == fsize.rlim_cur);
        if (scenario == PRIVATE) assert(!prctl(PR_SET_DUMPABLE, 0));
        if (scenario == COLLISION) {
            int fd = open(path, O_CREAT | O_EXCL | O_WRONLY, 0600);
            assert(fd >= 0 && write(fd, "old", 3) == 3);
            close(fd);
        }
        raise(SIGFPE);
        _exit(1);
    }
    siginfo_t si = {0};
    assert(!waitid(P_PID, pid, &si, WEXITED | WNOWAIT));
    assert(si.si_status == SIGFPE);
    int dumped = scenario >= NOTES;
    assert(si.si_code == (dumped ? CLD_DUMPED : CLD_KILLED));
    int status;
    assert(waitpid(pid, &status, 0) == pid);
    assert(WIFSIGNALED(status) && WTERMSIG(status) == SIGFPE);
    assert(!!WCOREDUMP(status) == dumped);
    int fd = open(path, O_RDONLY);
    if (scenario < COLLISION) {
        assert(fd < 0);
        return;
    }
    struct stat st;
    assert(fd >= 0 && !fstat(fd, &st));
    if (dumped) {
        Elf64_Ehdr hdr;
        Elf64_Phdr ph[2];
        assert((st.st_mode & 0777) == 0600);
        assert(read(fd, &hdr, sizeof(hdr)) == sizeof(hdr));
        assert(hdr.e_type == ET_CORE && hdr.e_phnum == 1 + (scenario == STACK));
        int size = sizeof(*ph) * hdr.e_phnum;
        assert(pread(fd, ph, size, hdr.e_phoff) == size);
        assert(ph[0].p_type == PT_NOTE && ph[0].p_filesz > 128);
        if (scenario == STACK)
            assert(ph[1].p_type == PT_LOAD && st.st_size == 8192);
    } else {
        assert(st.st_size == 3);
    }
    close(fd);
    assert(!unlink(path));
}

int main(void)
{
    assert(!chdir("/tmp"));
    for (int i = DISABLED; i <= STACK; i++) run(i);
    puts("PASS core limits, dumpable, exclusive creation, ELF notes, stack and wait status");
    return 0;
}
