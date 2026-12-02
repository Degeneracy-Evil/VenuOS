#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/vfs.h>
#include <time.h>
#include <unistd.h>

static const char *path="/work/tgoskits/.inode-record-persist";
static const char *alias="/work/tgoskits/.inode-record-hardlink";
static struct timespec fixed[2]={{1100000011,0},{1100000022,0}};
static unsigned char expected[8239];
static void check(int ok,const char *name)
{
    if (!ok) { fprintf(stderr,"PERSIST_FAIL %s errno=%d\n",name,errno); exit(1); }
}
static void verify_times(void)
{
    struct stat st;
    check(stat(path,&st)==0 && st.st_size==(off_t)sizeof(expected) && st.st_atim.tv_sec==fixed[0].tv_sec && st.st_mtim.tv_sec==fixed[1].tv_sec && (st.st_mode&0777)==0640 && st.st_nlink==2,"stat-restored");
}
static void read_contents(void)
{
    struct stat fs, peer;
    unsigned char data[sizeof expected];
    int fd=open(alias,O_RDONLY);
    check(fd>=0 && fstat(fd,&fs)==0 && stat(path,&peer)==0 && fs.st_ino==peer.st_ino,"alias-identity");
    check(read(fd,data,sizeof data)==sizeof data && memcmp(data,expected,sizeof data)==0,"read-all");
    check(read(fd,data,1)==0 && close(fd)==0,"eof-close");
    check(stat(alias,&fs)==0 && fs.st_atim.tv_sec!=fixed[0].tv_sec && fs.st_mtim.tv_sec==fixed[1].tv_sec,"atime-visible-after-close");
}
int main(int argc,char **argv)
{
    check(argc==2,"phase");
    for(size_t i=0;i<sizeof expected;i++) expected[i]=(unsigned char)((i*47u+19u) ^ (i/4096u));
    struct statfs volume;
    check(statfs("/work/tgoskits",&volume)==0 && volume.f_type==0xef53,"ext4");
    if(!strcmp(argv[1],"write")) {
        int fd=open(path,O_RDWR|O_CREAT|O_EXCL,0640);
        check(fd>=0 && write(fd,expected,sizeof expected)==sizeof expected && fsync(fd)==0 && close(fd)==0,"create-write-fsync-close");
        check(link(path,alias)==0 && utimensat(AT_FDCWD,path,fixed,0)==0,"link-and-utime");
        verify_times();
        read_contents();
        check(utimensat(AT_FDCWD,path,fixed,0)==0,"restore-times");
        verify_times();
        fd=open(path,O_RDONLY);
        check(fd>=0 && fsync(fd)==0 && close(fd)==0,"sync-file");
        sync();
        puts("PERSIST_WRITE_OK");
    } else {
        check(!strcmp(argv[1],"reboot"),"read-phase");
        verify_times();
        read_contents();
        int fd=open(alias,O_RDONLY);
        check(fd>=0 && unlink(path)==0 && unlink(alias)==0,"unlink");
        struct stat st;
        unsigned char data[9];
        check(fstat(fd,&st)==0 && !st.st_nlink && pread(fd,data,sizeof data,4094)==sizeof data && !memcmp(data,expected+4094,sizeof data),"unlinked-read-cross-page");
        check(close(fd)==0 && stat(path,&st)<0 && errno==ENOENT,"gone");
        sync();
        puts("PERSIST_REBOOT_OK");
    }
    return 0;
}
