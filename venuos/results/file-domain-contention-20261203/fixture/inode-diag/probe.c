#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { PAGES = 4096, PAGE = 4096, BYTES = PAGES * PAGE, MAX_WORKERS = 8 };
struct worker {
    _Atomic int ready, done;
    uint64_t start, end, sum;
    long minflt, majflt;
    int cpu_start, cpu_end;
};
struct group {
    _Atomic int go, finish;
    struct worker w[MAX_WORKERS];
};
static struct group *g;
static int fd, count, separate, getcpu_available, many, independent_open, pool[MAX_WORKERS], same_inode[MAX_WORKERS];
static volatile const unsigned char *shared;
static unsigned char buf[65536];

static void require(int ok, const char *what) {
    if (!ok) { fprintf(stderr,"MM_PROBE_FAIL %s errno=%d\n",what,errno); fflush(stderr); _Exit(2); }
}
static uint64_t ns(void) {
    struct timespec t; require(clock_gettime(CLOCK_MONOTONIC,&t)==0,"monotonic");
    return UINT64_C(1000000000)*t.tv_sec+t.tv_nsec;
}
static void until(_Atomic int *p) {
    unsigned i=0;
    while (!atomic_load_explicit(p,memory_order_acquire)) if (!(++i % 4096)) sched_yield();
}
static void pin(int id) {
    cpu_set_t s,r; CPU_ZERO(&s); CPU_SET(id,&s); CPU_ZERO(&r);
    require(sched_setaffinity(0,sizeof(s),&s)==0,"pin");
    require(sched_getaffinity(0,sizeof(r),&r)==0 && CPU_EQUAL(&s,&r),"read singleton mask");
}
static long long vmfaults(void) {
    FILE *f=fopen("/proc/vmstat","r"); if(!f) return -1;
    char k[80]; long long x;
    while(fscanf(f,"%79s %lld",k,&x)==2) if(!strcmp(k,"pgfault")){fclose(f);return x;}
    fclose(f); return -1;
}
static volatile const unsigned char *fresh(void) {
    void *p=mmap(NULL,BYTES,PROT_READ|PROT_WRITE,MAP_PRIVATE,fd,0);require(p!=MAP_FAILED,"fresh mmap");return p;
}
static unsigned value(int i) {return 1 + i%251;}
static void prewarm(void) {
    unsigned long sum=0;
    for(int off=0;off<BYTES;off+=(int)sizeof(buf)) {
        size_t got=0;
        while(got<sizeof(buf)){
            ssize_t n=pread(fd,buf+got,sizeof(buf)-got,off+(off_t)got);
            if(n<0 && errno==EINTR) continue;
            require(n>0,"warm pread");got+=(size_t)n;
        }
        for(int i=0;i<(int)sizeof(buf);i+=PAGE){
            require(buf[i]==value((off+i)/PAGE),"warm pattern");sum+=buf[i];
        }
    }
    require(sum==509256,"warm total");
}
static void *work(void *arg) {
    int id=(int)(intptr_t)arg;
    struct worker *w=&g->w[id];pin(id);
    if (separate) fd=independent_open ? same_inode[id] : pool[many ? id:0];
    volatile const unsigned char *p=separate?fresh():shared;
    struct rusage before={0},after={0};
    int has_usage=getrusage(RUSAGE_THREAD,&before)==0;
    w->cpu_start=getcpu_available?sched_getcpu():-1;
    require(w->cpu_start<0||w->cpu_start==id,"initial CPU");
    atomic_store_explicit(&w->ready,1,memory_order_release);
    until(&g->go);
    w->start=ns();
    uint64_t sum=0;
    for(int i=id*(PAGES/count);i<(id+1)*(PAGES/count);i++) sum+=p[(size_t)i*PAGE];
    w->end=ns();w->sum=sum;
    w->cpu_end=getcpu_available?sched_getcpu():-1;require(w->cpu_end<0||w->cpu_end==id,"final CPU");
    has_usage=has_usage && getrusage(RUSAGE_THREAD,&after)==0;
    w->minflt=has_usage?after.ru_minflt-before.ru_minflt:-1;
    w->majflt=has_usage?after.ru_majflt-before.ru_majflt:-1;
    atomic_store_explicit(&w->done,1,memory_order_release);
    until(&g->finish);
    if(separate) require(munmap((void*)p,BYTES)==0,"unmap independent");
    return NULL;
}
static void window(int input) {
    struct stat st;
    require(fstat(input, &st) == 0, "stat input");
    char cmd[128]; int n = snprintf(cmd, sizeof(cmd), "3 %ju %ju\n", (uintmax_t)st.st_dev, (uintmax_t)st.st_ino);
    int fd = open("/sys/kernel/debug/tracing/fault_metrics_window", O_WRONLY);
    require(fd >= 0 && write(fd, cmd, n) == n && close(fd) == 0, "open metrics window");
}
static void report(void) {
    sleep(4);
    int fd = open("/sys/kernel/debug/tracing/fault_metrics_report", O_RDONLY);
    require(fd >= 0, "read metrics");
    ssize_t n;
    while ((n = read(fd, buf, sizeof(buf))) > 0) require(fwrite(buf, 1, n, stdout) == (size_t)n, "report");
    require(n == 0 && close(fd) == 0, "finish metrics");
}
static void run(int round,int n,int processes) {
    count=n; separate=processes;
    for(int i=0;i<MAX_WORKERS;i++){fd=pool[i];prewarm();}
    fd=pool[0]; if(!separate) shared=fresh();
    g=mmap(NULL,sizeof(*g),PROT_READ|PROT_WRITE,MAP_SHARED|MAP_ANONYMOUS,-1,0);require(g!=MAP_FAILED,"group");
    memset(g,0,sizeof(*g));require(atomic_is_lock_free(&g->go),"shared atomics");
    pthread_t threads[MAX_WORKERS];pid_t pids[MAX_WORKERS];
    for(int i=0;i<n;i++) {
        if(separate) {
            pid_t pid=fork();require(pid>=0,"fork");
            if(!pid){work((void*)(intptr_t)i);_exit(0);}pids[i]=pid;
        } else {int e=pthread_create(&threads[i],NULL,work,(void*)(intptr_t)i);require(e==0,"pthread_create");}
    }
    for(int i=0;i<n;i++) until(&g->w[i].ready);
    window(pool[0]);
    long long before=vmfaults();uint64_t published=ns();
    atomic_store_explicit(&g->go,1,memory_order_release);
    /* The coordinator shares CPU 7 with the last worker in the eight-CPU guest. */
    for(int i=0;i<n;i++) {
        const struct timespec pause={.tv_nsec=1000000};
        while(!atomic_load_explicit(&g->w[i].done,memory_order_acquire))
            nanosleep(&pause,NULL);
    }
    uint64_t first=UINT64_MAX,last=0,sum=0;long min=0,maj=0;int has=1,cpu_seen=0;
    for(int i=0;i<n;i++) {
        struct worker *w=&g->w[i];uint64_t expected=0;
        for(int k=i*(PAGES/n);k<(i+1)*(PAGES/n);k++) expected+=value(k);
        require(w->sum==expected && w->end>w->start,"worker data/time");
        if(w->start<first)first=w->start;
        if(w->end>last)last=w->end;
        sum+=w->sum;has &= w->minflt>=0 && w->majflt>=0;min+=w->minflt;maj+=w->majflt;
        cpu_seen+=w->cpu_start==i && w->cpu_end==i;
    }
    long long after=vmfaults();
    require(sum==509256 && last>first && last>=published,"data sum");
    atomic_store_explicit(&g->finish,1,memory_order_release);
    for(int i=0;i<n;i++){
        if(!separate){require(pthread_join(threads[i],NULL)==0,"join");continue;}
        int st;pid_t r;do{r=waitpid(pids[i],&st,0);}while(r<0 && errno==EINTR);
        require(r==pids[i] && WIFEXITED(st) && WEXITSTATUS(st)==0,"child status");
    }
    if(!separate)require(munmap((void*)shared,BYTES)==0,"shared unmap");
    require(munmap(g,sizeof(*g))==0,"group unmap");
    printf("MM_RESULT round=%d mode=%s workers=%d pages=%d ns=%"PRIu64" active_ns=%"PRIu64" vmfault=%lld minflt=%ld majflt=%ld cpu_samples=%d checksum=%"PRIu64"\n",
           round,independent_open?"open":(many?"many":"one"),n,PAGES,last-published,last-first,
           before>=0&&after>=before?after-before:-1,has?min:-1L,has?maj:-1L,cpu_seen,sum);
}
int main(int argc,char **argv) {
    require(argc==4,"round mode workers");int r=atoi(argv[1]);require(r>=1 && r<=3,"round");
    setvbuf(stdout,NULL,_IOLBF,0);pin(7);
    require(sysconf(_SC_PAGESIZE)==PAGE,"page size");
    struct stat stats[MAX_WORKERS];
    for(int i=0;i<MAX_WORKERS;i++){
        char path[64];snprintf(path,sizeof(path),"/fault-inode-%d",i);
        pool[i]=open(path,O_RDONLY);require(pool[i]>=0,"open file pool");
        require(fstat(pool[i],&stats[i])==0 && stats[i].st_size==BYTES,"equal 16 MiB");
        for(int j=0;j<i;j++)require(stats[j].st_dev==stats[i].st_dev && stats[j].st_ino!=stats[i].st_ino,"distinct inodes");
    }
    for(int i=0;i<MAX_WORKERS;i++){
        struct stat st;
        same_inode[i]=open("/fault-inode-0",O_RDONLY);
        require(same_inode[i]>=0 && fstat(same_inode[i],&st)==0,"independent open");
        require(st.st_dev==stats[0].st_dev && st.st_ino==stats[0].st_ino,"same inode");
    }
    int workers=atoi(argv[3]);
    require(workers==1||workers==2||workers==4||workers==8,"workers");
    require(!strcmp(argv[2],"one")||!strcmp(argv[2],"many")||!strcmp(argv[2],"open"),"inode mode"); many=!strcmp(argv[2],"many"); independent_open=!strcmp(argv[2],"open");
    getcpu_available=sched_getcpu()>=0;
    run(r,workers,1);
    for(int i=0;i<MAX_WORKERS;i++){require(close(pool[i])==0 && close(same_inode[i])==0,"close pool");}
    report();puts("MM_PROBE_PASS");return 0;
}
