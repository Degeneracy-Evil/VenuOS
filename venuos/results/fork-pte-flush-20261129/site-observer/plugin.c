/* SPDX-License-Identifier: Apache-2.0 */
/* Independent RV64 translation-invalidation instruction counts between explicit guest markers. */
#include <glib.h>
#include <inttypes.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <qemu-plugin.h>

QEMU_PLUGIN_EXPORT int qemu_plugin_version = QEMU_PLUGIN_VERSION;

typedef struct { uint64_t pc; uint32_t word; uint64_t *counts; GHashTable **callers; } Site;
typedef struct __attribute__((aligned(64))) {
    atomic_bool busy;
    struct qemu_plugin_register *ra;
    GByteArray *scratch;
} Cpu;
static Cpu *cpus;
static unsigned int cpu_count;
static GHashTable *sites;
static GMutex sites_lock;
static atomic_bool active, started, stopped;
static gint64 start_us, end_us;
static uint64_t low = UINT64_C(0xffffffc000000000), high = UINT64_MAX;
static uint64_t begin_pc = 0x10000, end_pc = 0x10000;
static char *output;

static const char *kind(uint32_t w)
{
    if ((w & UINT32_C(0xfe007fff)) == UINT32_C(0x12000073)) {
        unsigned int addr = (w >> 15) & 31, asid = (w >> 20) & 31;
        if (asid) { return addr ? "sfence_asid_page" : "sfence_asid_all"; }
        return addr ? "sfence_global_page" : "sfence_global_all";
    }
    if ((w & 0x7f) == 0x73 && (w >> 20) == 0x180) {
        unsigned int op = (w >> 12) & 7, src = (w >> 15) & 31;
        if (!op || op == 4) { return NULL; }
        if ((op == 2 || op == 3 || op == 6 || op == 7) && !src) { return "satp_read"; }
        return "satp_write_instruction";
    }
    if ((w & 0x707f) == 0x100f) { return "fence_i"; }
    return NULL;
}

static void report(void)
{
    GString *s = g_string_new(NULL);
    g_string_append_printf(s, "{\"started\":%s,\"stopped\":%s,\"host_window_s\":%.6f,\"sites\":[",
        atomic_load(&started) ? "true" : "false", atomic_load(&stopped) ? "true" : "false",
        (end_us - start_us) / 1000000.0);
    g_mutex_lock(&sites_lock);
    GHashTableIter iter;
    gpointer value;
    bool comma = false;
    g_hash_table_iter_init(&iter, sites);
    while (g_hash_table_iter_next(&iter, NULL, &value)) {
        Site *site = value;
        uint64_t total = 0;
        for (unsigned int i = 0; i < cpu_count; i++) { total += site->counts[i * 8]; }
        if (!total) { continue; }
        g_string_append_printf(s, "%s{\"pc\":\"0x%" PRIx64 "\",\"word\":\"%08x\",\"kind\":\"%s\",\"count\":%" PRIu64 ",\"cpus\":[",
            comma ? "," : "", site->pc, site->word, kind(site->word), total);
        for (unsigned int i = 0; i < cpu_count; i++) {
            g_string_append_printf(s, "%s%" PRIu64, i ? "," : "", site->counts[i * 8]);
        }
        g_string_append(s, "],\"callers\":[");
        bool caller_comma = false;
        for (unsigned int cpu = 0; cpu < cpu_count; cpu++) {
            if (!site->callers[cpu]) { continue; }
            GHashTableIter caller_iter;
            gpointer key, count;
            g_hash_table_iter_init(&caller_iter, site->callers[cpu]);
            while (g_hash_table_iter_next(&caller_iter, &key, &count)) {
                g_string_append_printf(s,
                    "%s{\"ra\":\"0x%" PRIx64 "\",\"cpu\":%u,\"count\":%" PRIu64 "}",
                    caller_comma ? "," : "", *(uint64_t *)key, cpu, *(uint64_t *)count);
                caller_comma = true;
            }
        }
        g_string_append(s, "]}");
        comma = true;
    }
    g_mutex_unlock(&sites_lock);
    g_string_append(s, "]}\n");
    GError *error = NULL;
    if (!g_file_set_contents(output, s->str, s->len, &error)) {
        g_error("mmu-instructions report: %s", error->message);
    }
    g_string_free(s, true);
}

static void execute(unsigned int index, void *userdata)
{
    if (index >= cpu_count) { g_error("mmu-instructions: unexpected CPU"); }
    atomic_store_explicit(&cpus[index].busy, true, memory_order_seq_cst);
    if (atomic_load_explicit(&active, memory_order_seq_cst)) {
        Site *site = userdata;
        site->counts[index * 8]++;
        /* Each table has exactly one vCPU writer. The stop busy-barrier
         * publishes it before report(), just like the primary counters. */
        if (!site->callers[index]) {
            site->callers[index] = g_hash_table_new_full(g_int64_hash, g_int64_equal, g_free, g_free);
        }
        Cpu *cpu = &cpus[index];
        uint64_t ra;
        g_byte_array_set_size(cpu->scratch, 0);
        if (qemu_plugin_read_register(cpu->ra, cpu->scratch) != 8) {
            g_error("mmu-instructions: RA register read failed");
        }
        memcpy(&ra, cpu->scratch->data, sizeof(ra));
        ra = GUINT64_FROM_LE(ra);
        uint64_t *count = g_hash_table_lookup(site->callers[index], &ra);
        if (!count) {
            uint64_t *key = g_new(uint64_t, 1);
            *key = ra;
            count = g_new0(uint64_t, 1);
            g_hash_table_insert(site->callers[index], key, count);
        }
        (*count)++;
    }
    atomic_store_explicit(&cpus[index].busy, false, memory_order_seq_cst);
}

static void marker(unsigned int index, void *userdata)
{
    (void)index;
    if (userdata) {
        if (atomic_load(&started) || atomic_load(&stopped)) { g_error("mmu-instructions: repeated begin"); }
        start_us = g_get_monotonic_time();
        atomic_store(&started, true);
        atomic_store_explicit(&active, true, memory_order_seq_cst);
    } else {
        if (!atomic_load(&started) || atomic_load(&stopped)) { g_error("mmu-instructions: unmatched end"); }
        atomic_store_explicit(&active, false, memory_order_seq_cst);
        for (unsigned int i = 0; i < cpu_count; i++) {
            while (atomic_load_explicit(&cpus[i].busy, memory_order_seq_cst)) { g_thread_yield(); }
        }
        end_us = g_get_monotonic_time();
        atomic_store(&stopped, true);
        report();
    }
}

static void translate(qemu_plugin_id_t id, struct qemu_plugin_tb *tb)
{
    (void)id;
    for (size_t i = 0; i < qemu_plugin_tb_n_insns(tb); i++) {
        struct qemu_plugin_insn *insn = qemu_plugin_tb_get_insn(tb, i);
        if (qemu_plugin_insn_size(insn) != 4) { continue; }
        uint32_t word;
        if (qemu_plugin_insn_data(insn, &word, 4) != 4) { g_error("short instruction read"); }
        word = GUINT32_FROM_LE(word);
        uint64_t pc = qemu_plugin_insn_vaddr(insn);
        if (pc == begin_pc && word == 0x5a100013) {
            qemu_plugin_register_vcpu_insn_exec_cb(insn, marker, QEMU_PLUGIN_CB_NO_REGS, (void *)1);
        } else if (pc == end_pc && word == 0x5a200013) {
            qemu_plugin_register_vcpu_insn_exec_cb(insn, marker, QEMU_PLUGIN_CB_NO_REGS, NULL);
        }
        if (pc < low || pc >= high || !kind(word)) { continue; }
        g_mutex_lock(&sites_lock);
        Site *site = g_hash_table_lookup(sites, &pc);
        if (!site) {
            site = g_new0(Site, 1);
            site->pc = pc;
            site->word = word;
            /* Separate cache lines for each vCPU's sole counter writer. */
            site->counts = g_new0(uint64_t, cpu_count * 8);
            site->callers = g_new0(GHashTable *, cpu_count);
            g_hash_table_insert(sites, &site->pc, site);
        } else if (site->word != word) { g_error("mmu-instructions: instruction changed at a fixed PC"); }
        g_mutex_unlock(&sites_lock);
        qemu_plugin_register_vcpu_insn_exec_cb(insn, execute, QEMU_PLUGIN_CB_R_REGS, site);
    }
}

static void init_cpu(qemu_plugin_id_t id, unsigned int index)
{
    (void)id;
    if (index >= cpu_count) { g_error("mmu-instructions: unexpected CPU init"); }
    Cpu *cpu = &cpus[index];
    cpu->scratch = g_byte_array_new();
    GArray *registers = qemu_plugin_get_registers();
    for (unsigned int i = 0; i < registers->len; i++) {
        qemu_plugin_reg_descriptor *reg = &g_array_index(registers, qemu_plugin_reg_descriptor, i);
        if (!strcmp(reg->name, "ra") || !strcmp(reg->name, "x1")) { cpu->ra = reg->handle; }
    }
    g_array_free(registers, true);
    if (!cpu->ra) { g_error("mmu-instructions: RA unavailable"); }
}

static void finish(qemu_plugin_id_t id, void *unused)
{
    (void)id; (void)unused;
    if (!atomic_load(&stopped)) { end_us = g_get_monotonic_time(); }
    report();
}

QEMU_PLUGIN_EXPORT int qemu_plugin_install(qemu_plugin_id_t id, const qemu_info_t *info,
                                          int argc, char **argv)
{
    for (int i = 0; i < argc; i++) {
        if (g_str_has_prefix(argv[i], "out=")) { output = g_strdup(argv[i] + 4); }
        else if (g_str_has_prefix(argv[i], "low=")) { low = g_ascii_strtoull(argv[i] + 4, NULL, 16); }
        else if (g_str_has_prefix(argv[i], "high=")) { high = g_ascii_strtoull(argv[i] + 5, NULL, 16); }
        else if (g_str_has_prefix(argv[i], "begin_pc=")) { begin_pc = g_ascii_strtoull(argv[i] + 9, NULL, 16); }
        else if (g_str_has_prefix(argv[i], "end_pc=")) { end_pc = g_ascii_strtoull(argv[i] + 7, NULL, 16); }
        else { return -1; }
    }
    if (!output || strcmp(info->target_name, "riscv64") || low >= high) { return -1; }
    cpu_count = info->system_emulation ? info->system.max_vcpus : 1;
    if (!cpu_count || cpu_count > 256) { return -1; }
    cpus = aligned_alloc(64, sizeof(Cpu) * cpu_count);
    if (!cpus) { return -1; }
    memset(cpus, 0, sizeof(Cpu) * cpu_count);
    for (unsigned int i = 0; i < cpu_count; i++) { atomic_init(&cpus[i].busy, false); }
    sites = g_hash_table_new(g_int64_hash, g_int64_equal);
    qemu_plugin_register_vcpu_init_cb(id, init_cpu);
    qemu_plugin_register_vcpu_tb_trans_cb(id, translate);
    qemu_plugin_register_atexit_cb(id, finish, NULL);
    return 0;
}
