#include <glib.h>
#include <inttypes.h>
#include <qemu-plugin.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

QEMU_PLUGIN_EXPORT int qemu_plugin_version = QEMU_PLUGIN_VERSION;

enum observation { COMPARE, FINISH, BREAK_FULL, BREAK_PAGE, AFTER_BREAK, BEGIN_WINDOW, END_WINDOW };
struct site { uint64_t pc; size_t size; uint32_t word; enum observation type; };
struct registers {
    struct qemu_plugin_register *size, *old, *replacement;
    GByteArray *bytes;
};
static struct registers *guest_registers;
static unsigned cpus;
static GMutex lock;
static gboolean started, active, ended;
static char *output;
static struct site sites[] = {
    {0xffffffff808d05aa, 2, 0x8db1, COMPARE},
    {0xffffffff808d05c4, 4, 0x120d8073, FINISH},
    {0xffffffff808d05bc, 4, 0x12000073, BREAK_FULL},
    {0xffffffff808d05d4, 4, 0x120d8073, BREAK_PAGE},
    {0xffffffff808d03e8, 4, 0x120d8073, AFTER_BREAK},
    {0,4,0x5a100013,BEGIN_WINDOW}, {0,4,0x5a200013,END_WINDOW},
};
struct counts { guint64 all, identical, ad_only, writable_only, different_ad, different_pfn; };
static struct counts by_size[3];
static guint64 fences[4];
static uint64_t read_register(struct registers *cpu, struct qemu_plugin_register *reg) {
    uint64_t result;
    g_byte_array_set_size(cpu->bytes, 0);
    if (qemu_plugin_read_register(reg,cpu->bytes) != sizeof(result)) g_error("missing RV register value");
    memcpy(&result,cpu->bytes->data,sizeof(result));
    return GUINT64_FROM_LE(result);
}
static void save_counts(void) {
    GString *s=g_string_new("{\"leaf_sizes\":{");
    const char *const names[]={"4k","2m","1g"};
    for (size_t i=0;i<3;i++) {
        struct counts *c=&by_size[i];
        g_string_append_printf(s,"%s\"%s\":{\"all\":%"PRIu64",\"identical\":%"PRIu64",\"ad_only\":%"PRIu64",\"w_only\":%"PRIu64",\"different_ad\":%"PRIu64",\"different_pfn\":%"PRIu64"}",
            i?",":"",names[i],c->all,c->identical,c->ad_only,c->writable_only,c->different_ad,c->different_pfn);
    }
    g_string_append_printf(s,"},\"plain_post_fence\":%"PRIu64",\"bbm_pre_full\":%"PRIu64",\"bbm_pre_address\":%"PRIu64",\"bbm_post_address\":%"PRIu64"}\n",fences[0],fences[1],fences[2],fences[3]);
    GError *error=NULL;
    if (!g_file_set_contents(output,s->str,s->len,&error)) g_error("writing report: %s",error->message);
    g_string_free(s,TRUE);
}
static void observe(unsigned cpu_index,void *userdata) {
    enum observation action=((struct site *)userdata)->type;
    g_mutex_lock(&lock);
    if (action==BEGIN_WINDOW) {
        if (started) g_error("repeated begin");
        started=active=TRUE;
    } else if (action==END_WINDOW) {
        if (!active || ended) g_error("unmatched end");
        active=FALSE;
        ended=TRUE;
        save_counts();
    } else if (active && action==COMPARE) {
        struct registers *cpu=&guest_registers[cpu_index];
        uint64_t size=read_register(cpu,cpu->size);
        uint64_t old=read_register(cpu,cpu->old);
        uint64_t replacement=read_register(cpu,cpu->replacement);
        uint64_t differing=old^replacement;
        unsigned group;
        if (size==4096) group=0;
        else if (size==2097152) group=1;
        else if (size==1073741824) group=2;
        else g_error("unexpected leaf size %"PRIu64,size);
        struct counts *c=&by_size[group];
        c->all++;
        c->identical += differing==0;
        c->ad_only += differing && !(differing & ~(uint64_t)0xc0);
        c->writable_only += differing==4;
        c->different_ad += !!(differing&0xc0);
        c->different_pfn += !!(differing&0x003ffffffffffc00ULL);
    } else if (active) fences[action-FINISH]++;
    g_mutex_unlock(&lock);
}
static void translate(qemu_plugin_id_t id,struct qemu_plugin_tb *tb) {
    (void)id;
    uint64_t page=qemu_plugin_tb_vaddr(tb)>>12;
    if (page!=(sites[0].pc>>12) && page+1!=(sites[0].pc>>12)
        && page!=(sites[5].pc>>12) && page+1!=(sites[5].pc>>12)
        && page!=(sites[6].pc>>12) && page+1!=(sites[6].pc>>12)) return;
    for (size_t i=0;i<qemu_plugin_tb_n_insns(tb);i++) {
        struct qemu_plugin_insn *insn=qemu_plugin_tb_get_insn(tb,i);
        uint64_t pc=qemu_plugin_insn_vaddr(insn);
        for (size_t k=0;k<G_N_ELEMENTS(sites);k++) {
            struct site *site=&sites[k];
            if (pc!=site->pc) continue;
            uint32_t word=0;
            if (qemu_plugin_insn_size(insn)!=site->size || qemu_plugin_insn_data(insn,&word,site->size)!=site->size || GUINT32_FROM_LE(word)!=site->word) {
                if (site->type>=BEGIN_WINDOW) continue;
                g_error("word mismatch at %"PRIx64,pc);
            }
            qemu_plugin_register_vcpu_insn_exec_cb(insn,observe,site->type==COMPARE ? QEMU_PLUGIN_CB_R_REGS : QEMU_PLUGIN_CB_NO_REGS,site);
        }
    }
}
static void init(qemu_plugin_id_t id,unsigned index) {
    (void)id;
    if (index>=cpus) g_error("CPU index");
    struct registers *cpu=&guest_registers[index];
    cpu->bytes=g_byte_array_new();
    GArray *descriptors=qemu_plugin_get_registers();
    for (unsigned i=0;i<descriptors->len;i++) {
        qemu_plugin_reg_descriptor *reg=&g_array_index(descriptors,qemu_plugin_reg_descriptor,i);
        if (!strcmp(reg->name,"a0") || !strcmp(reg->name,"x10")) cpu->size=reg->handle;
        if (!strcmp(reg->name,"a1") || !strcmp(reg->name,"x11")) cpu->old=reg->handle;
        if (!strcmp(reg->name,"a2") || !strcmp(reg->name,"x12")) cpu->replacement=reg->handle;
    }
    g_array_free(descriptors,TRUE);
    if (!cpu->size || !cpu->old || !cpu->replacement) g_error("incomplete register list");
}
QEMU_PLUGIN_EXPORT int qemu_plugin_install(qemu_plugin_id_t id,const qemu_info_t *info,int argc,char **argv) {
    if (!info->system_emulation || strcmp(info->target_name,"riscv64")) return -1;
    for (int i=0;i<argc;i++) {
        if (g_str_has_prefix(argv[i],"out=")) output=g_strdup(argv[i]+4);
        else if (g_str_has_prefix(argv[i],"begin=")) sites[5].pc=g_ascii_strtoull(argv[i]+6,NULL,16);
        else if (g_str_has_prefix(argv[i],"end=")) sites[6].pc=g_ascii_strtoull(argv[i]+4,NULL,16);
        else return -1;
    }
    if (!output || !sites[5].pc || !sites[6].pc) return -1;
    cpus=info->system.max_vcpus;
    guest_registers=g_new0(struct registers,cpus);
    qemu_plugin_register_vcpu_init_cb(id,init);
    qemu_plugin_register_vcpu_tb_trans_cb(id,translate);
    return 0;
}
