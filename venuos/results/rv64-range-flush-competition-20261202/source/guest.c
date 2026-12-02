#define main historic_cpu_mm_main
#include "probe.c"
#undef main

int main(int argc, char **argv)
{
    require(argc == 2, "usage: rv-range SAMPLE");
    setvbuf(stdout, NULL, _IOLBF, 0);
    sample = number(argv[1]);
    scale = 4;
    pin(0);
    require(sysconf(_SC_PAGESIZE) == 4096, "4 KiB base pages");
    protect_one(4096, 128, "protect_1page", 0);
    protect_one(64 * 1024, 128, "protect_resident_64k", 0);
    protect_one(2 * MIB, 32, "protect_resident_2m", 0);
    remote_protect();
    require(sched_getcpu() == 0, "final CPU placement");
    puts("RANGE_PROBE_PASS");
    return 0;
}
