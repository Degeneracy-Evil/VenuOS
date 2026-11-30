/* SPDX-License-Identifier: Apache-2.0 */
/* Attribute kernel scopes to executing contexts across scheduler handoffs. */
#define _POSIX_C_SOURCE 200809L
#include <glib.h>
#include <inttypes.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <qemu-plugin.h>

QEMU_PLUGIN_EXPORT int qemu_plugin_version = QEMU_PLUGIN_VERSION;
#define DEPTH 32
#define SITE_LIMIT 128
enum { ENTER, LEAVE, VECTOR, USER_TRAP_END, USER_ENTER, RESTORE,
       RESTORE_USER, RESTORE_KERNEL, PRIV_RETURN, SWITCH_BEGIN, SWITCH_END, PLAN, RESUME, POST_RETURN };
enum { SAVE_KERNEL, SAVE_USER, RESTORE_K, RESTORE_U, ENTER_U, SWITCH_RAW,
       TRANSITION_K, TRANSITION_U, SHORT_COUNT };
typedef struct { uint64_t pc; unsigned int event, fn; } Site;
typedef struct {
    unsigned int fn, parent;
    uint64_t entries, completed, cpu, self, completed_cpu, span_wall;
    uint64_t irq_dispatch, irq_return, plans, switches, min, max, hist[64];
} Path;
typedef struct { unsigned int path, phase; uint64_t sp, ra, begin, wall; } Frame;
typedef struct {
    uint64_t key, accumulated;
    int owner, last_cpu;
    unsigned int depth;
    Frame frames[DEPTH];
    GArray *paths;
} Context;
typedef struct { bool active; uint64_t begin; } ShortFrame;
typedef struct { uint64_t calls, cpu; } ShortStat;
typedef struct {
    struct qemu_plugin_register *ra, *sp, *tp;
    GByteArray *scratch;
    Context *context;
    bool kernel, idle, seen, ended, return_user;
    uint64_t overhead, callbacks, last, first_wall, end_wall, kernel_cpu, user_cpu;
    uint64_t switches, resumed_scopes, migrations;
    ShortFrame saving, restoring, entering, switching, transitioning;
    ShortStat shorts[SHORT_COUNT];
} Cpu;
static Cpu *cpus;
static unsigned int cpu_count, site_count;
static Site sites[SITE_LIMIT];
static GHashTable *contexts;
static GMutex registry_lock;
static atomic_bool started, stopped;
static uint64_t start_wall, stop_wall;
static uint64_t begin_pc=0x10000, end_pc=0x10000;
static uint32_t begin_word, end_word;
static char *output;
static bool loongarch;
static qemu_plugin_u64 scoped, pending_return;
static Site post_return_site={0,POST_RETURN,0};

static uint64_t now(clockid_t clock)
{
    struct timespec ts;
    if (clock_gettime(clock,&ts)) { g_error("trap-boundary: clock failed"); }
    return (uint64_t)ts.tv_sec*1000000000+ts.tv_nsec;
}
static uint64_t read_reg(Cpu *c, struct qemu_plugin_register *reg)
{
    uint64_t value;
    g_byte_array_set_size(c->scratch,0);
    if (qemu_plugin_read_register(reg,c->scratch)!=8) { g_error("trap-boundary: register read"); }
    memcpy(&value,c->scratch->data,8);
    return GUINT64_FROM_LE(value);
}
static Path *path_at(Context *c, unsigned int id) { return &g_array_index(c->paths,Path,id); }
static void charge(Context *c, uint64_t delta)
{
    c->accumulated+=delta;
    for (unsigned int i=0;i<c->depth;i++) {
        Frame *f=&c->frames[i]; Path *p=path_at(c,f->path);
        p->cpu+=delta;
        if (p->fn==1) {
            if (f->phase) { p->irq_return+=delta; } else { p->irq_dispatch+=delta; }
        }
    }
    if (c->depth) { path_at(c,c->frames[c->depth-1].path)->self+=delta; }
}
static void advance(Cpu *c, uint64_t adjusted, uint64_t wall)
{
    if (!c->seen) { c->seen=true; c->first_wall=wall; c->last=adjusted; return; }
    if (adjusted<c->last) { g_error("trap-boundary: nonmonotonic CPU time"); }
    uint64_t delta=adjusted-c->last;
    if (!c->idle) {
        if (c->kernel) {
            c->kernel_cpu+=delta;
            if (c->context) { charge(c->context,delta); }
        } else { c->user_cpu+=delta; }
    }
    c->last=adjusted;
}
/* Each context has one executing vCPU. Registry unlock publishes its final
 * accounting updates to the next owner. The guest clears outgoing on_cpu only
 * in the switch tail after our raw-switch RET callback, so a migrated context
 * cannot resume while we are still charging the outgoing assembly interval. */
static void bind_context(Cpu *c, unsigned int index, bool switching)
{
    uint64_t key=read_reg(c,c->tp);
    if (!key) { g_error("trap-boundary: null current context"); }
    if (c->context && c->context->key==key) { return; }
    g_mutex_lock(&registry_lock);
    if (c->context) {
        if (c->context->owner!=(int)index || (!switching && c->context->depth)) {
            g_error("trap-boundary: unobserved context handoff cpu=%u",index);
        }
        c->context->owner=-1;
    }
    Context *next=g_hash_table_lookup(contexts,&key);
    if (!next) {
        next=g_new0(Context,1); next->key=key; next->owner=-1; next->last_cpu=-1;
        next->paths=g_array_new(false,true,sizeof(Path));
        g_hash_table_insert(contexts,&next->key,next);
    }
    if (next->owner!=-1) { g_error("trap-boundary: context executing twice"); }
    if (next->depth) {
        c->resumed_scopes++;
        if (next->last_cpu!=(int)index) { c->migrations++; }
    }
    next->owner=index; next->last_cpu=index; c->context=next;
    g_mutex_unlock(&registry_lock);
}
static void close_short(Cpu *c, ShortFrame *f, unsigned int kind, uint64_t adjusted)
{
    if (!f->active) { return; }
    c->shorts[kind].calls++; c->shorts[kind].cpu+=adjusted-f->begin; f->active=false;
}
static void leave_scope(Cpu *c, unsigned int index, unsigned int fn, uint64_t wall)
{
    Context *ctx=c->context;
    if (!ctx || !ctx->depth) { g_error("trap-boundary: return without scope"); }
    Frame *f=&ctx->frames[ctx->depth-1]; Path *p=path_at(ctx,f->path);
    uint64_t sp=read_reg(c,c->sp),ra=read_reg(c,c->ra);
    if (p->fn!=fn || f->sp!=sp || f->ra!=ra) {
        g_error("trap-boundary: unmatched return cpu=%u fn=%u top=%u sp=%" PRIx64 "/%" PRIx64 " ra=%" PRIx64 "/%" PRIx64,
            index,fn,p->fn,sp,f->sp,ra,f->ra);
    }
    uint64_t duration=ctx->accumulated-f->begin;
    p->completed++; p->completed_cpu+=duration; p->span_wall+=wall-f->wall;
    p->min=MIN(p->min,duration); p->max=MAX(p->max,duration);
    p->hist[duration?63u-__builtin_clzll(duration):0]++;
    ctx->depth--;
}
static void execute(unsigned int index, void *data)
{
    Site *s=data; Cpu *c=&cpus[index];
    if (s->event==POST_RETURN) { qemu_plugin_u64_set(pending_return,index,0); }
    if (s->event==RESUME) {
        Context *ctx=c->context;
        if (!ctx || !ctx->depth) { return; }
        Frame *f=&ctx->frames[ctx->depth-1];
        if (path_at(ctx,f->path)->fn!=s->fn || f->ra!=s->pc) { return; }
    }
    /* Maintain privilege state before the marked measurement window. */
    if (!atomic_load_explicit(&started,memory_order_acquire) || c->ended) {
        if (s->event==RESTORE_USER) { c->return_user=true; }
        if (s->event==RESTORE_KERNEL) { c->return_user=false; }
        if (s->event==PRIV_RETURN) { c->kernel=!c->return_user; }
        if (s->event==VECTOR) { c->kernel=true; }
        return;
    }
    uint64_t raw=now(CLOCK_THREAD_CPUTIME_ID), wall=now(CLOCK_MONOTONIC);
    uint64_t adjusted=raw-c->overhead;
    advance(c,adjusted,wall);
    if (atomic_load_explicit(&stopped,memory_order_acquire)) {
        c->ended=true; c->end_wall=wall; goto done;
    }
    switch (s->event) {
    case VECTOR:
        c->kernel=true;
        if (c->saving.active) { g_error("trap-boundary: overlapping entry assembly"); }
        c->saving=(ShortFrame){true,adjusted};
        break;
    case USER_TRAP_END:
        bind_context(c,index,false);
        close_short(c,&c->saving,SAVE_USER,adjusted);
        break;
    case USER_ENTER:
        bind_context(c,index,false);
        c->entering=(ShortFrame){true,adjusted};
        break;
    case RESTORE:
        /* Both ordinary RET and tail-dispatched handlers reach this assembly
         * continuation. Use one equivalent boundary on both architectures. */
        if (c->context && c->context->depth) {
            Frame *f=&c->context->frames[c->context->depth-1];
            if (path_at(c->context,f->path)->fn==0 && f->ra==s->pc) {
                leave_scope(c,index,0,wall);
            }
        }
        c->restoring=(ShortFrame){true,adjusted};
        break;
    case RESTORE_USER: c->return_user=true; break;
    case RESTORE_KERNEL: c->return_user=false; break;
    case PRIV_RETURN:
        close_short(c,&c->restoring,c->return_user?RESTORE_U:RESTORE_K,adjusted);
        if (c->return_user) {
            close_short(c,&c->entering,ENTER_U,adjusted);
            if (c->context && c->context->depth) {
                Frame *f=&c->context->frames[c->context->depth-1];
                g_error("trap-boundary: open scope at user return cpu=%u top=%u ra=%" PRIx64,
                    index,path_at(c->context,f->path)->fn,f->ra);
            }
        }
        c->transitioning=(ShortFrame){true,adjusted};
        qemu_plugin_u64_set(pending_return,index,1);
        break;
    case POST_RETURN:
        close_short(c,&c->transitioning,c->return_user?TRANSITION_U:TRANSITION_K,adjusted);
        c->kernel=!c->return_user;
        break;
    case SWITCH_BEGIN:
        if (c->switching.active) { g_error("trap-boundary: nested raw switch"); }
        c->switching=(ShortFrame){true,adjusted}; c->switches++;
        if (c->context) {
            for (unsigned int i=0;i<c->context->depth;i++) {
                Path *p=path_at(c->context,c->context->frames[i].path);
                if (p->fn==1) { p->switches++; }
            }
        }
        break;
    case SWITCH_END:
        close_short(c,&c->switching,SWITCH_RAW,adjusted);
        bind_context(c,index,true);
        break;
    case PLAN:
        if (c->context) {
            for (unsigned int i=c->context->depth;i>0;i--) {
                Path *p=path_at(c->context,c->context->frames[i-1].path);
                if (p->fn==1) { p->plans++; break; }
            }
        }
        break;
    case ENTER: {
        bind_context(c,index,false);
        if (!s->fn) { close_short(c,&c->saving,SAVE_KERNEL,adjusted); }
        Context *ctx=c->context;
        if (s->fn==3) {
            for (unsigned int i=ctx->depth;i>0;i--) {
                if (path_at(ctx,ctx->frames[i-1].path)->fn==1) { ctx->frames[i-1].phase=1; break; }
            }
        }
        unsigned int parent=ctx->depth?ctx->frames[ctx->depth-1].path+1:0, path;
        for (path=0;path<ctx->paths->len;path++) {
            Path *p=path_at(ctx,path);
            if (p->fn==s->fn && p->parent==parent) { break; }
        }
        if (path==ctx->paths->len) {
            Path p={.fn=s->fn,.parent=parent,.min=UINT64_MAX};
            g_array_append_val(ctx->paths,p);
        }
        if (ctx->depth==DEPTH) { g_error("trap-boundary: scope depth exceeded"); }
        path_at(ctx,path)->entries++;
        ctx->frames[ctx->depth++]=(Frame){path,0,read_reg(c,c->sp),read_reg(c,c->ra),ctx->accumulated,wall};
        break;
    }
    case RESUME:
    case LEAVE: {
        leave_scope(c,index,s->fn,wall);
        break;
    }
    default: g_error("trap-boundary: unknown event");
    }
    qemu_plugin_u64_set(scoped,index,c->context && c->context->depth);
done:
    c->callbacks++; c->overhead+=now(CLOCK_THREAD_CPUTIME_ID)-raw;
}
static void idle_event(unsigned int index, bool idle)
{
    Cpu *c=&cpus[index];
    if (atomic_load(&started) && !c->ended) {
        uint64_t raw=now(CLOCK_THREAD_CPUTIME_ID),wall=now(CLOCK_MONOTONIC);
        advance(c,raw-c->overhead,wall);
        if (atomic_load(&stopped)) { c->ended=true; c->end_wall=wall; }
        c->callbacks++; c->overhead+=now(CLOCK_THREAD_CPUTIME_ID)-raw;
    }
    c->idle=idle;
}
static void idle_cb(qemu_plugin_id_t id,unsigned int index) { (void)id; idle_event(index,true); }
static void resume_cb(qemu_plugin_id_t id,unsigned int index) { (void)id; idle_event(index,false); }
static void marker(unsigned int index,void *data)
{
    (void)index;
    if (GPOINTER_TO_UINT(data)==1) {
        if (atomic_load(&started)) { g_error("trap-boundary: repeated begin"); }
        start_wall=now(CLOCK_MONOTONIC); atomic_store_explicit(&started,true,memory_order_release);
    } else {
        if (!atomic_load(&started) || atomic_load(&stopped)) { g_error("trap-boundary: invalid end"); }
        stop_wall=now(CLOCK_MONOTONIC); atomic_store_explicit(&stopped,true,memory_order_release);
    }
}
static void init_cpu(qemu_plugin_id_t id,unsigned int index)
{
    (void)id;
    if (index>=cpu_count) { g_error("trap-boundary: CPU capacity"); }
    Cpu *c=&cpus[index]; c->kernel=true; c->scratch=g_byte_array_new();
    GArray *regs=qemu_plugin_get_registers();
    for (unsigned int i=0;i<regs->len;i++) {
        qemu_plugin_reg_descriptor *r=&g_array_index(regs,qemu_plugin_reg_descriptor,i);
        if (!strcmp(r->name,"ra") || !strcmp(r->name,loongarch?"r1":"x1")) { c->ra=r->handle; }
        if (!strcmp(r->name,"sp") || !strcmp(r->name,loongarch?"r3":"x2")) { c->sp=r->handle; }
        if (!strcmp(r->name,"tp") || !strcmp(r->name,loongarch?"r2":"x4")) { c->tp=r->handle; }
    }
    g_array_free(regs,true);
    if (!c->ra || !c->sp || !c->tp) { g_error("trap-boundary: RA/SP/TP unavailable"); }
}
static void translate(qemu_plugin_id_t id,struct qemu_plugin_tb *tb)
{
    (void)id;
    /* Only the first translated block after SRET/ERTN calls back. This includes
     * the privileged-return helper and TB dispatch, before resumed code runs. */
    qemu_plugin_register_vcpu_tb_exec_cond_cb(tb,execute,QEMU_PLUGIN_CB_NO_REGS,
        QEMU_PLUGIN_COND_NE,pending_return,0,&post_return_site);
    for (size_t i=0;i<qemu_plugin_tb_n_insns(tb);i++) {
        struct qemu_plugin_insn *insn=qemu_plugin_tb_get_insn(tb,i);
        uint64_t pc=qemu_plugin_insn_vaddr(insn);
        for (unsigned int s=0;s<site_count;s++) {
            Site *site=&sites[s];
            if (site->pc!=pc) { continue; }
            bool conditional=site->event==LEAVE || site->event==RESUME || (site->event==ENTER && site->fn>=2);
            if (conditional) {
                qemu_plugin_register_vcpu_insn_exec_cond_cb(insn,execute,QEMU_PLUGIN_CB_R_REGS,
                    QEMU_PLUGIN_COND_NE,scoped,0,site);
            } else {
                qemu_plugin_register_vcpu_insn_exec_cb(insn,execute,QEMU_PLUGIN_CB_R_REGS,site);
            }
        }
        if ((pc==begin_pc || pc==end_pc) && qemu_plugin_insn_size(insn)==4) {
            uint32_t word;
            if (qemu_plugin_insn_data(insn,&word,4)!=4) { g_error("trap-boundary: marker read"); }
            word=GUINT32_FROM_LE(word);
            if ((pc==begin_pc && word==begin_word) || (pc==end_pc && word==end_word)) {
                qemu_plugin_register_vcpu_insn_exec_cb(insn,marker,QEMU_PLUGIN_CB_NO_REGS,
                    GUINT_TO_POINTER(word==begin_word?1:2));
            }
        }
    }
}
static void finish(qemu_plugin_id_t id,void *data)
{
    (void)id; (void)data;
    GString *json=g_string_new(NULL);
    g_string_append_printf(json,"{\"version\":1,\"started\":%s,\"stopped\":%s,\"start_wall_ns\":%" PRIu64 ",\"stop_wall_ns\":%" PRIu64 ",\"cpus\":[",
        started?"true":"false",stopped?"true":"false",start_wall,stop_wall);
    for (unsigned int i=0;i<cpu_count;i++) {
        Cpu *c=&cpus[i];
        g_string_append_printf(json,"%s{\"cpu\":%u,\"seen\":%s,\"ended\":%s,\"idle\":%s,\"kernel_cpu_ns\":%" PRIu64 ",\"user_cpu_ns\":%" PRIu64
            ",\"probe_cpu_ns\":%" PRIu64 ",\"callbacks\":%" PRIu64 ",\"switches\":%" PRIu64 ",\"resumed_scopes\":%" PRIu64
            ",\"migrations\":%" PRIu64 ",\"first_wall_ns\":%" PRIu64 ",\"end_wall_ns\":%" PRIu64 ",\"shorts\":[",
            i?",":"",i,c->seen?"true":"false",c->ended?"true":"false",c->idle?"true":"false",c->kernel_cpu,c->user_cpu,c->overhead,c->callbacks,
            c->switches,c->resumed_scopes,c->migrations,c->first_wall,c->end_wall);
        for (unsigned int j=0;j<SHORT_COUNT;j++) {
            g_string_append_printf(json,"%s[%" PRIu64 ",%" PRIu64 "]",j?",":"",c->shorts[j].calls,c->shorts[j].cpu);
        }
        g_string_append(json,"]}");
    }
    g_string_append(json,"],\"contexts\":[");
    GHashTableIter iter; gpointer value; bool comma=false;
    g_hash_table_iter_init(&iter,contexts);
    while (g_hash_table_iter_next(&iter,NULL,&value)) {
        Context *c=value;
        if (!c->paths->len) { continue; }
        g_string_append_printf(json,"%s{\"key\":\"%" PRIx64 "\",\"owner\":%d,\"accumulated\":%" PRIu64 ",\"frames\":[",comma?",":"",c->key,c->owner,c->accumulated);
        comma=true;
        for (unsigned int i=0;i<c->depth;i++) {
            Frame *f=&c->frames[i];
            g_string_append_printf(json,"%s[%u,%" PRIu64 "]",i?",":"",f->path,c->accumulated-f->begin);
        }
        g_string_append(json,"],\"paths\":[");
        for (unsigned int i=0;i<c->paths->len;i++) {
            Path *p=path_at(c,i);
            g_string_append_printf(json,"%s{\"id\":%u,\"fn\":%u,\"parent\":%u,\"entries\":%" PRIu64 ",\"completed\":%" PRIu64
                ",\"cpu_ns\":%" PRIu64 ",\"self_cpu_ns\":%" PRIu64 ",\"completed_cpu_ns\":%" PRIu64 ",\"span_wall_ns\":%" PRIu64
                ",\"irq_dispatch_ns\":%" PRIu64 ",\"irq_return_ns\":%" PRIu64 ",\"plans\":%" PRIu64 ",\"switches\":%" PRIu64
                ",\"min_ns\":%" PRIu64 ",\"max_ns\":%" PRIu64 ",\"histogram\":[",i?",":"",i,p->fn,p->parent,p->entries,p->completed,
                p->cpu,p->self,p->completed_cpu,p->span_wall,p->irq_dispatch,p->irq_return,p->plans,p->switches,p->min,p->max);
            for (unsigned int b=0;b<64;b++) { g_string_append_printf(json,"%s%" PRIu64,b?",":"",p->hist[b]); }
            g_string_append(json,"]}");
        }
        g_string_append(json,"]}");
    }
    g_string_append(json,"]}\n");
    if (!g_file_set_contents(output,json->str,json->len,NULL)) { g_error("trap-boundary: output"); }
    g_string_free(json,true);
}
QEMU_PLUGIN_EXPORT int qemu_plugin_install(qemu_plugin_id_t id,const qemu_info_t *info,int argc,char **argv)
{
    char *input=NULL;
    for (int i=0;i<argc;i++) {
        if (g_str_has_prefix(argv[i],"sites=")) { input=argv[i]+6; }
        else if (g_str_has_prefix(argv[i],"out=")) { output=g_strdup(argv[i]+4); }
        else if (g_str_has_prefix(argv[i],"begin=")) { begin_word=g_ascii_strtoull(argv[i]+6,NULL,16); }
        else if (g_str_has_prefix(argv[i],"end=")) { end_word=g_ascii_strtoull(argv[i]+4,NULL,16); }
        else if (g_str_has_prefix(argv[i],"begin_pc=")) { begin_pc=g_ascii_strtoull(argv[i]+9,NULL,16); }
        else if (g_str_has_prefix(argv[i],"end_pc=")) { end_pc=g_ascii_strtoull(argv[i]+7,NULL,16); }
        else { return -1; }
    }
    loongarch=!strcmp(info->target_name,"loongarch64");
    if (!input || !output || !begin_word || !end_word || (!loongarch && strcmp(info->target_name,"riscv64"))) { return -1; }
    gchar *text;
    if (!g_file_get_contents(input,&text,NULL,NULL)) { return -1; }
    gchar **lines=g_strsplit(text,"\n",-1);
    for (unsigned int i=0;lines[i] && *lines[i];i++) {
        unsigned int event,fn; uint64_t pc;
        if (sscanf(lines[i],"%u %u %" SCNx64,&event,&fn,&pc)!=3 || event>RESUME || fn>=4 || site_count==SITE_LIMIT) { return -1; }
        sites[site_count++]=(Site){pc,event,fn};
    }
    g_strfreev(lines); g_free(text);
    cpu_count=info->system_emulation?info->system.max_vcpus:1;
    if (!cpu_count || !site_count) { return -1; }
    cpus=g_new0(Cpu,cpu_count); contexts=g_hash_table_new(g_int64_hash,g_int64_equal);
    struct qemu_plugin_scoreboard *score=qemu_plugin_scoreboard_new(sizeof(uint64_t));
    scoped=qemu_plugin_scoreboard_u64(score);
    score=qemu_plugin_scoreboard_new(sizeof(uint64_t));
    pending_return=qemu_plugin_scoreboard_u64(score);
    qemu_plugin_register_vcpu_init_cb(id,init_cpu);
    qemu_plugin_register_vcpu_idle_cb(id,idle_cb); qemu_plugin_register_vcpu_resume_cb(id,resume_cb);
    qemu_plugin_register_vcpu_tb_trans_cb(id,translate); qemu_plugin_register_atexit_cb(id,finish,NULL);
    return 0;
}
