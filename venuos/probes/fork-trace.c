// Run with stderr attached to the guest console. The two deliberate copy
// faults should identify clone3/args and pidfd/copyout. Any subsequent
// EFAULT on a normal fork is unexpected.
#define _GNU_SOURCE
#include <assert.h>
#include <errno.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

struct args {
    uint64_t flags, pidfd, child_tid, parent_tid, exit_signal, stack, stack_size, tls;
};

int main(int argc, char **argv)
{
    if (argc > 1)
        return 0;
    struct args a = { .flags = 0x1000 /* CLONE_PIDFD */, .pidfd = 1, .exit_signal = SIGCHLD };
    assert(syscall(SYS_clone3, (void *)1, sizeof a) == -1 && errno == EFAULT);
    assert(syscall(SYS_clone3, &a, sizeof a) == -1 && errno == EFAULT);
    assert(waitpid(-1, 0, WNOHANG) == -1 && errno == ECHILD);
    unsigned char *p = mmap(NULL, 65536, PROT_READ | PROT_WRITE,
                            MAP_ANONYMOUS | MAP_PRIVATE, -1, 0);
    assert(p != MAP_FAILED);
    const char *limit = getenv("FORK_ROUNDS");
    int rounds = limit ? atoi(limit) : 32;
    assert(rounds > 0);
    for (int n = 0; n < rounds; n++) {
        pid_t kids[12];
        p[0] = 0x5a;
        for (int j = 0; j < 12; j++) {
            pid_t pid = fork();
            if (pid == -1) {
                perror("fork");
                fprintf(stderr, "round=%d slot=%d\n", n, j);
                return 1;
            }
            if (!pid) {
                p[0] = 0x33;
                p[4096 * j] = j;
                if (!(j % 3)) {
                    execl(argv[0], argv[0], "worker", (char *)NULL);
                    _exit(127);
                }
                _exit(0);
            }
            kids[j] = pid;
        }
        for (int j = 11; j >= 0; j--) {
            int status;
            assert(waitpid(kids[j], &status, 0) == kids[j]);
            assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
        }
        assert(p[0] == 0x5a);
    }
    assert(!munmap(p, 65536));
    printf("fork trace OK, %d batches of 12 children\n", rounds);
    return 0;
}
