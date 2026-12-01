#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <netinet/tcp.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/socket.h>
#include <unistd.h>

static int verify;
static unsigned initial;
static void require(int value, const char *what) {
    if (!value) { fprintf(stderr, "STARTUP_FAIL %s errno=%d\n", what, errno); exit(1); }
}
static void observe(int fd, const char *side, const char *phase, int nodelay, unsigned expected) {
    struct tcp_info info={0};
    socklen_t len=sizeof(info);
    require(getsockopt(fd, IPPROTO_TCP, TCP_INFO, &info, &len)==0 &&
            len>=offsetof(struct tcp_info, tcpi_ato)+sizeof(info.tcpi_ato), "TCP_INFO");
    int nd=-1;
    len=sizeof(nd);
    require(getsockopt(fd,IPPROTO_TCP,TCP_NODELAY,&nd,&len)==0 && nd==nodelay,"NODELAY");
    printf("STARTUP_STATE side=%s phase=%s nodelay=%d ato_us=%u\n",side,phase,nd,info.tcpi_ato);
    require(!verify || info.tcpi_ato==expected,"phase delay");
}
static void connected(int listener, struct sockaddr_in *addr, int mode, int *active, int *passive) {
    *active=socket(AF_INET,SOCK_STREAM,0);
    require(*active>=0,"active");
    if (mode) require(setsockopt(*active,IPPROTO_TCP,TCP_NODELAY,&mode,sizeof(mode))==0,"set active");
    require(connect(*active,(void*)addr,sizeof(*addr))==0,"connect");
    *passive=accept(listener,NULL,NULL);
    require(*passive>=0,"accept");
    if (mode) require(setsockopt(*passive,IPPROTO_TCP,TCP_NODELAY,&mode,sizeof(mode))==0,"set passive");
}
static void receive(int reader,int writer,const char *side,int mode) {
    char b=0;
    require(recv(reader,&b,1,MSG_DONTWAIT)==-1 && (errno==EAGAIN||errno==EWOULDBLOCK),"empty");
    observe(reader,side,"would-block",mode,initial);
    require(write(writer,"AB",2)==2,"two bytes");
    require(recv(reader,&b,1,MSG_PEEK)==1 && b=='A',"peek");
    require(recv(reader,&b,0,MSG_DONTWAIT)==0,"zero on ready");
    observe(reader,side,"peek-zero",mode,initial);
    require(read(reader,&b,1)==1 && b=='A',"first consumption");
    observe(reader,side,"first-byte",mode,10000);
    require(read(reader,&b,1)==1 && b=='B',"second byte");
    require(shutdown(writer,SHUT_WR)==0 && read(reader,&b,1)==0,"EOF");
    observe(reader,side,"drained-eof",mode,10000);
}
int main(int argc,char **argv) {
    require(argc==2,"expected startup ATO or host");
    verify=argv[1][0]!='h';
    initial=(unsigned)strtoul(argv[1],NULL,10);
    struct sockaddr_in addr={.sin_family=AF_INET,.sin_addr.s_addr=htonl(INADDR_LOOPBACK)};
    socklen_t len=sizeof(addr);
    int l=socket(AF_INET,SOCK_STREAM,0);
    require(l>=0 && bind(l,(void*)&addr,len)==0 && listen(l,4)==0 && getsockname(l,(void*)&addr,&len)==0,"listen");
    for(int mode=0;mode<=1;mode++){
        int a,b;
        connected(l,&addr,mode,&a,&b);
        observe(a,"active","connected",mode,initial);
        observe(b,"passive","connected",mode,initial);
        receive(b,a,"passive",mode);
        observe(a,"active","peer-consumed",mode,initial);
        receive(a,b,"active",mode);
        close(a); close(b);
        connected(l,&addr,mode,&a,&b);
        require(shutdown(a,SHUT_WR)==0,"shutdown unused");
        char byte;
        require(read(b,&byte,1)==0,"initial EOF");
        observe(b,"passive","empty-eof",mode,initial);
        close(a); close(b);
    }
    puts("STARTUP_PHASE_OK");
    return 0;
}
