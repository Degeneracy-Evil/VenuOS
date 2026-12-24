#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>
#define CHECK(expr) do { if (!(expr)) { dprintf(2,"FAIL %d %s errno=%d\n",__LINE__,#expr,errno); _exit(1); } } while (0)
static long now_ms(void) {
    struct timespec t;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t)==0);
    return t.tv_sec*1000+t.tv_nsec/1000000;
}
int main(void) {
    int master = posix_openpt(O_RDWR|O_NOCTTY);
    int n=-1, ld=-1;
    char buf[32];
    CHECK(master >= 0 && grantpt(master)==0);
    char *path = ptsname(master);
    CHECK(path && ioctl(master,TIOCGPTLCK,&n)==0 && n==1);
    CHECK(open(path,O_RDWR|O_NOCTTY)==-1 && errno==EIO);
    CHECK(unlockpt(master)==0 && ioctl(master,TIOCGPTLCK,&n)==0 && n==0);
    int fd = open(path,O_RDWR|O_NOCTTY);
    CHECK(fd>=0 && ioctl(fd,TIOCGETD,&ld)==0 && ld==0);
    CHECK(ioctl(fd,TIOCSETD,&ld)==0);
    CHECK(write(master,"a",1)==1);
    usleep(10000);
    CHECK(ioctl(fd,FIONREAD,&n)==0 && n==0);
    CHECK(write(master,"b\n",2)==2);
    struct pollfd wait={fd,POLLIN,0};
    CHECK(poll(&wait,1,1000)==1);
    CHECK(ioctl(fd,FIONREAD,&n)==0 && n==3);
    CHECK(read(fd,buf,32)==3 && !memcmp(buf,"ab\n",3));
    struct termios t;
    CHECK(tcgetattr(fd,&t)==0);
    cfmakeraw(&t);
    t.c_cc[VMIN]=0;
    t.c_cc[VTIME]=1;
    CHECK(tcsetattr(fd,TCSANOW,&t)==0);
    long start=now_ms();
    CHECK(read(fd,buf,32)==0 && now_ms()-start>=90);
    t.c_cc[VMIN]=8;
    CHECK(tcsetattr(fd,TCSANOW,&t)==0 && write(master,"xy",2)==2);
    start=now_ms();
    CHECK(read(fd,buf,32)==2 && now_ms()-start>=90 && !memcmp(buf,"xy",2));
    CHECK(write(master,"k",1)==1 && read(fd,buf,1)==1 && *buf=='k');
    CHECK(close(fd)==0 && close(master)==0);
    puts("PASS devpts lock, canonical queue depth, VTIME and inter-byte timeout");
    return 0;
}
