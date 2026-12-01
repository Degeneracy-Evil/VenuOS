#define _POSIX_C_SOURCE 200809L
#include <arpa/inet.h>
#include <errno.h>
#include <inttypes.h>
#include <netinet/tcp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#ifdef LARGE_STREAM
static const int sizes[] = {262144};
#define SAMPLE_PREFIX "STREAM_SAMPLE "
#define SUCCESS "STREAM_PROBE_OK"
#else
static const int sizes[] = {1459, 1460, 1461, 1517, 4096};
#define SAMPLE_PREFIX "LOOP_SAMPLE "
#define SUCCESS "LOOP_PROBE_OK"
#endif
enum { SIZES = sizeof(sizes)/sizeof(sizes[0]), ROUNDS = 7 };
static void fail(const char *msg) { perror(msg); exit(1); }
static uint64_t ns(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) fail("clock_gettime");
    return (uint64_t)t.tv_sec * 1000000000u + (uint64_t)t.tv_nsec;
}
static unsigned char pattern(int seq, int i) {
    return (unsigned char)((i * 31 + i / 257 + seq * 13) & 255);
}
static void expect_transfer(ssize_t actual, size_t expected, const char *name) {
    if (actual < 0) fail(name);
    if ((size_t)actual != expected) {
        fprintf(stderr, "%s short %zd/%zu\n", name, actual, expected);
        exit(1);
    }
}
struct sample { uint64_t start, returned; };

int main(void) {
    struct sockaddr_in addr = {.sin_family=AF_INET, .sin_addr.s_addr=htonl(INADDR_LOOPBACK)};
    socklen_t addrlen=sizeof(addr);
    int listener=socket(AF_INET, SOCK_STREAM, 0), gate[2], timestamps[2];
    if (listener < 0 || bind(listener,(void*)&addr,sizeof(addr)) ||
        listen(listener,4) || getsockname(listener,(void*)&addr,&addrlen) ||
        pipe(gate) || pipe(timestamps)) fail("setup");
    pid_t child=fork();
    if (child<0) fail("fork");
    if (child==0) { close(listener); close(gate[1]); close(timestamps[0]); }
    else { close(gate[0]); close(timestamps[1]); }
    for (int round=0; round<ROUNDS; ++round) {
        for (int slot=0; slot<SIZES; ++slot) {
            int index=(slot+round)%SIZES, size=sizes[index];
            for(int order=0; order<2; ++order) {
                int nodelay=(order+round+slot)%2;
                int seq=round*SIZES*2+slot*2+order;
#ifdef LARGE_STREAM
                static unsigned char buf[262144];
#else
                unsigned char buf[4096];
#endif
                char signal='r';
                struct sample sample;
                if (!child) {
                    int fd=socket(AF_INET,SOCK_STREAM,0);
                    if (fd<0) fail("client socket");
                    if (nodelay && setsockopt(fd,IPPROTO_TCP,TCP_NODELAY,&nodelay,sizeof(nodelay)))
                        fail("set nodelay");
                    int effective=-1;
                    socklen_t len=sizeof(effective);
                    if (getsockopt(fd,IPPROTO_TCP,TCP_NODELAY,&effective,&len) || effective!=nodelay)
                        fail("get nodelay");
                    if (connect(fd,(void*)&addr,sizeof(addr))) fail("connect");
                    for (int i=0;i<size;++i) buf[i]=pattern(seq,i);
                    expect_transfer(read(gate[0],&signal,1),1,"client start");
                    sample.start=ns();
#ifdef LARGE_STREAM
                    size_t sent=0;
                    while (sent<(size_t)size) {
                        ssize_t n=write(fd,buf+sent,(size_t)size-sent);
                        if(n<0 && errno==EINTR) continue;
                        if(n<=0) fail("stream write");
                        sent+=(size_t)n;
                    }
#else
                    ssize_t sent=write(fd,buf,(size_t)size);
#endif
                    sample.returned=ns();
#ifndef LARGE_STREAM
                    expect_transfer(sent,(size_t)size,"single client write");
#endif
                    expect_transfer(write(timestamps[1],&sample,sizeof(sample)),sizeof(sample),"timestamps");
                    /* FIN would let Nagle release the tail. Keep the connection open. */
                    expect_transfer(read(gate[0],&signal,1),1,"client finish");
                    close(fd);
                } else {
                    int fd=accept(listener,NULL,NULL);
                    if (fd<0) fail("accept");
                    expect_transfer(write(gate[1],&signal,1),1,"server start");
                    ssize_t first=read(fd,buf,(size_t)size);
                    uint64_t first_time=ns(), done=first_time;
                    if(first<=0) fail("first read");
                    int reads=1;
                    size_t got=(size_t)first;
                    while(got<(size_t)size) {
                        ssize_t n=read(fd,buf+got,(size_t)size-got);
                        done=ns();
                        if(n<=0) fail("incomplete payload");
                        got+=(size_t)n;
                        ++reads;
                    }
                    for (int i=0; i<size; ++i)
                        if(buf[i]!=pattern(seq,i)) { fprintf(stderr,"payload mismatch at %d\n",i); return 1; }
                    expect_transfer(read(timestamps[0],&sample,sizeof(sample)),sizeof(sample),"timestamps");
                    if(first_time<sample.start || done<first_time || sample.returned<sample.start) {
                        fprintf(stderr,"clock moved backward\n"); return 1;
                    }
                    expect_transfer(write(gate[1],&signal,1),1,"server finish");
                    close(fd);
                    printf(SAMPLE_PREFIX "round=%d bytes=%d nodelay=%d first=%zd reads=%d write_ns=%" PRIu64
                           " first_ns=%" PRIu64 " total_ns=%" PRIu64 " tail_ns=%" PRIu64 "\n",
                           round,size,nodelay,first,reads,sample.returned-sample.start,
                           first_time-sample.start,done-sample.start,done-first_time);
                }
            }
        }
    }
    if(!child) _exit(0);
    int status;
    if(waitpid(child,&status,0)!=child || !WIFEXITED(status) || WEXITSTATUS(status)) return 1;
    puts(SUCCESS);
    return 0;
}
