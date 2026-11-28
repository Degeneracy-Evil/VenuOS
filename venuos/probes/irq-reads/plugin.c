/* SPDX-License-Identifier: Apache-2.0 */
/* Independent RV64 sstatus instruction counts between explicit guest markers. */
#include <glib.h>
#include <inttypes.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <qemu-plugin.h>

QEMU_PLUGIN_EXPORT int qemu_plugin_version = QEMU_PLUGIN_VERSION;

typedef struct { uint64_t pc; uint32_t word; uint64_t *counts; } Site;
typedef struct __attribute__((aligned(64))) { atomic_bool busy; } Cpu;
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
    unsigned int op = (w >> 12) & 7, src = (w >> 15) & 31, rd = (w >> 7) & 31;
    if ((op == 2 || op == 3 || op == 6 || op == 7) && !src) { return "read"; }
    if ((op == 1 || op == 5) && !rd) { return "write"; }
    return "rmw";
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
        g_string_append(s, "]}");
        comma = true;
    }
    g_mutex_unlock(&sites_lock);
    g_string_append(s, "]}\n");
    GError *error = NULL;
    if (!g_file_set_contents(output, s->str, s->len, &error)) {
        g_error("irq-reads report: %s", error->message);
    }
    g_string_free(s, true);
}

static void execute(unsigned int index, void *userdata)
{
    if (index >= cpu_count) { g_error("irq-reads: unexpected CPU"); }
    atomic_store_explicit(&cpus[index].busy, true, memory_order_seq_cst);
    if (atomic_load_explicit(&active, memory_order_seq_cst)) {
        Site *site = userdata;
        site->counts[index * 8]++;
    }
    atomic_store_explicit(&cpus[index].busy, false, memory_order_seq_cst);
}

static void marker(unsigned int index, void *userdata)
{
    (void)index;
    if (userdata) {
        if (atomic_load(&started) || atomic_load(&stopped)) { g_error("irq-reads: repeated begin"); }
        start_us = g_get_monotonic_time();
        atomic_store(&started, true);
        atomic_store_explicit(&active, true, memory_order_seq_cst);
    } else {
        if (!atomic_load(&started) || atomic_load(&stopped)) { g_error("irq-reads: unmatched end"); }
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
        unsigned int op = (word >> 12) & 7;
        if (pc < low || pc >= high || (word & 0x7f) != 0x73 || (word >> 20) != 0x100 || !op || op == 4) { continue; }
        g_mutex_lock(&sites_lock);
        Site *site = g_hash_table_lookup(sites, &pc);
        if (!site) {
            site = g_new0(Site, 1);
            site->pc = pc;
            site->word = word;
            /* Separate cache lines for each vCPU's sole counter writer. */
            site->counts = g_new0(uint64_t, cpu_count * 8);
            g_hash_table_insert(sites, &site->pc, site);
        } else if (site->word != word) { g_error("irq-reads: instruction changed at a fixed PC"); }
        g_mutex_unlock(&sites_lock);
        qemu_plugin_register_vcpu_insn_exec_cb(insn, execute, QEMU_PLUGIN_CB_NO_REGS, site);
    }
}

static void finish(qemu_plugin_id_t id, void *unused)
{
    (void)id; (void)unused;
    if (!atomic_load(&stopped)) { end_us = g_get_monotonic_time(); report(); }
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
    for (unsigned int i = 0; i < cpu_count; i++) { atomic_init(&cpus[i].busy, false); }
    sites = g_hash_table_new(g_int64_hash, g_int64_equal);
    qemu_plugin_register_vcpu_tb_trans_cb(id, translate);
    qemu_plugin_register_atexit_cb(id, finish, NULL);
    return 0;
}
