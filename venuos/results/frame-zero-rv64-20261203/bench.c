typedef unsigned long ulong;
extern void *release_memset(void *, int, ulong);
extern void cbo_clear(void *, ulong);
extern void stores_clear(void *, ulong);
enum { SMALL=4096, LARGE=2*1024*1024, REGION=8*1024*1024, GUARD=4096 };
static unsigned char bytes[REGION + 2*GUARD] __attribute__((aligned(4096)));
static void put(char c) {
    volatile unsigned char *uart=(void *)0x10000000;
    while ((uart[5]&32)==0) {}
    *uart=c;
}
static void text(const char *s) { while (*s) put(*s++); }
static void num(ulong n) {
    char a[24];unsigned i=0;do{a[i++]='0'+n%10;n/=10;}while(n);
    while(i)put(a[--i]);
}
static ulong ticks(void) { ulong n; asm volatile("rdtime %0":"=r"(n)::"memory");return n; }
static void finish(unsigned status) {
    text(status ? "ZERO_FAIL\n" : "ZERO_PASS\n");
    *(volatile unsigned *)0x100000=status?0x13333:0x5555;
    for (;;) asm volatile("wfi");
}
static void clear(unsigned method, void *p, ulong n) {
    if(method==0) release_memset(p,0,n);
    else if(method==1) cbo_clear(p,n);
    else stores_clear(p,n);
}
static void trial(unsigned method, unsigned round, ulong size) {
    release_memset(bytes,0x5a,sizeof(bytes));
    unsigned char *p=bytes+GUARD;
    /* First pass verifies every initialized byte and the adjacent guards. */
    clear(method,p,size);
    for (ulong i=0;i<sizeof(bytes);i++)
        if(bytes[i] != (i>=GUARD && i<GUARD+size ? 0 : 0x5a))finish(1);
    /* Keep call size/placement and the total 64 MiB identical for all methods. */
    ulong begin=ticks();
    for (unsigned pass=0;pass<8;pass++)
        for (ulong i=0;i<REGION;i+=size) clear(method,p+i,size);
    ulong elapsed=ticks()-begin;
    for (ulong i=0;i<sizeof(bytes);i++)
        if(bytes[i] != (i>=GUARD && i<GUARD+REGION ? 0 : 0x5a))finish(1);
    text("ZERO method=");num(method);text(" size=");num(size);
    text(" round=");num(round);text(" ticks=");num(elapsed);text("\n");
}
void run(void) {
    for (unsigned r=0;r<3;r++)
        for (unsigned k=0;k<3;k++){
            unsigned m=(r+k)%3;
            trial(m,r,SMALL);trial(m,r,LARGE);
        }
    finish(0);
}
