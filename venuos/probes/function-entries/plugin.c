/* SPDX-License-Identifier: Apache-2.0 */
/* Count emitted function entries and return-address owners, not samples. */
#include <glib.h>
#include <inttypes.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <qemu-plugin.h>

QEMU_PLUGIN_EXPORT int qemu_plugin_version = QEMU_PLUGIN_VERSION;

typedef struct { uint64_t start, size; } Function;
typedef struct { uint64_t key, calls; } Edge;
typedef struct __attribute__((aligned(64))) {
    atomic_bool busy;
    struct qemu_plugin_register *ra;
    GByteArray *scratch;
    uint64_t *calls;
    GHashTable *edges;
    Edge *last;
} Cpu;

static Function *functions;
static unsigned int function_count, cpu_count;
static Cpu *cpus;
static atomic_bool active;
static atomic_bool started, stopped;
static gint64 start_us, end_us;
static uint32_t begin_word, end_word;
static uint64_t begin_pc = 0x10000, end_pc = 0x10000;
static char *output;

static unsigned int owner(uint64_t pc)
{
    unsigned int low = 0, high = function_count;
    while (low < high) {
        unsigned int mid = low + (high - low) / 2;
        if (functions[mid].start <= pc) { low = mid + 1; } else { high = mid; }
    }
    if (low && pc - functions[low - 1].start < functions[low - 1].size) {
        return low - 1;
    }
    return function_count;
}

static void report(void)
{
    GString *json = g_string_new(NULL);
    g_string_append_printf(json,
        "{\"version\":1,\"started\":%s,\"stopped\":%s,\"host_window_s\":%.6f,"
        "\"function_count\":%u,\"unknown_caller_id\":%u,\"cpus\":[",
        started ? "true" : "false", stopped ? "true" : "false",
        (end_us - start_us) / 1000000.0, function_count, function_count);
    for (unsigned int i = 0; i < cpu_count; i++) {
        Cpu *cpu = &cpus[i];
        g_string_append_printf(json, "%s{\"cpu\":%u,\"entries\":[", i ? "," : "", i);
        if (!cpu->calls) {
            g_string_append(json, "],\"edges\":[]}");
            continue;
        }
        bool comma = false;
        for (unsigned int f = 0; f < function_count; f++) {
            if (cpu->calls[f]) {
                g_string_append_printf(json, "%s[%u,%" PRIu64 "]",
                                       comma ? "," : "", f, cpu->calls[f]);
                comma = true;
            }
        }
        g_string_append(json, "],\"edges\":[");
        GHashTableIter iter;
        gpointer value;
        comma = false;
        g_hash_table_iter_init(&iter, cpu->edges);
        while (g_hash_table_iter_next(&iter, NULL, &value)) {
            Edge *edge = value;
            g_string_append_printf(json, "%s[%u,%u,%" PRIu64 "]", comma ? "," : "",
                (unsigned int)(edge->key >> 32), (unsigned int)edge->key, edge->calls);
            comma = true;
        }
        g_string_append(json, "]}");
    }
    g_string_append(json, "]}\n");
    GError *error = NULL;
    if (!g_file_set_contents(output, json->str, json->len, &error)) {
        g_error("function-entries: report failed: %s", error->message);
    }
    g_string_free(json, true);
}

static void execute(unsigned int index, void *userdata)
{
    unsigned int id = GPOINTER_TO_UINT(userdata) - 1;
    if (index >= cpu_count) { g_error("function-entries: unexpected CPU"); }
    if (id >= function_count) {
        if (id == function_count) {
            if (started || stopped) { g_error("function-entries: repeated begin"); }
            start_us = g_get_monotonic_time();
            /* The end marker can execute on another CPU. Publish its clock
             * before the started flag, independently of guest migration. */
            atomic_store_explicit(&started, true, memory_order_release);
            atomic_store_explicit(&active, true, memory_order_seq_cst);
        } else {
            if (!started || stopped) { g_error("function-entries: unmatched end"); }
            atomic_store_explicit(&active, false, memory_order_seq_cst);
            /* The total order ensures a callback either observes inactive or
             * publishes busy before the stop. No counter writer survives this. */
            for (unsigned int i = 0; i < cpu_count; i++) {
                while (atomic_load_explicit(&cpus[i].busy, memory_order_seq_cst)) {
                    g_thread_yield();
                }
            }
            end_us = g_get_monotonic_time();
            stopped = true;
            report();
        }
        return;
    }
    Cpu *cpu = &cpus[index];
    atomic_store_explicit(&cpu->busy, true, memory_order_seq_cst);
    if (atomic_load_explicit(&active, memory_order_seq_cst)) {
        uint64_t ra;
        g_byte_array_set_size(cpu->scratch, 0);
        if (qemu_plugin_read_register(cpu->ra, cpu->scratch) != 8) {
            g_error("function-entries: cannot read return address");
        }
        memcpy(&ra, cpu->scratch->data, 8);
        ra = GUINT64_FROM_LE(ra);
        unsigned int caller = ra ? owner(ra - 1) : function_count;
        uint64_t key = (uint64_t)id << 32 | caller;
        Edge *edge = cpu->last;
        if (!edge || edge->key != key) {
            edge = g_hash_table_lookup(cpu->edges, &key);
            if (!edge) {
                edge = g_new0(Edge, 1);
                edge->key = key;
                g_hash_table_insert(cpu->edges, &edge->key, edge);
            }
            cpu->last = edge;
        }
        cpu->calls[id]++;
        edge->calls++;
    }
    atomic_store_explicit(&cpu->busy, false, memory_order_seq_cst);
}

static void init_cpu(qemu_plugin_id_t id, unsigned int index)
{
    (void)id;
    if (index >= cpu_count) { g_error("function-entries: CPU capacity exceeded"); }
    Cpu *cpu = &cpus[index];
    cpu->scratch = g_byte_array_new();
    cpu->calls = g_new0(uint64_t, function_count);
    cpu->edges = g_hash_table_new_full(g_int64_hash, g_int64_equal, NULL, g_free);
    GArray *regs = qemu_plugin_get_registers();
    for (unsigned int i = 0; i < regs->len; i++) {
        qemu_plugin_reg_descriptor *reg = &g_array_index(regs, qemu_plugin_reg_descriptor, i);
        if (!strcmp(reg->name, "ra") || !strcmp(reg->name, "x1") || !strcmp(reg->name, "r1")) {
            cpu->ra = reg->handle;
        }
    }
    g_array_free(regs, true);
    if (!cpu->ra) { g_error("function-entries: return-address register unavailable"); }
}

static void translate(qemu_plugin_id_t id, struct qemu_plugin_tb *tb)
{
    (void)id;
    for (size_t i = 0; i < qemu_plugin_tb_n_insns(tb); i++) {
        struct qemu_plugin_insn *insn = qemu_plugin_tb_get_insn(tb, i);
        uint64_t pc = qemu_plugin_insn_vaddr(insn);
        unsigned int f = owner(pc);
        if (f < function_count && functions[f].start == pc) {
            qemu_plugin_register_vcpu_insn_exec_cb(insn, execute, QEMU_PLUGIN_CB_R_REGS,
                                                 GUINT_TO_POINTER(f + 1));
        } else if ((pc == begin_pc || pc == end_pc) && qemu_plugin_insn_size(insn) == 4) {
            uint32_t word;
            if (qemu_plugin_insn_data(insn, &word, 4) != 4) { g_error("short marker read"); }
            word = GUINT32_FROM_LE(word);
            if ((pc == begin_pc && word == begin_word) || (pc == end_pc && word == end_word)) {
                qemu_plugin_register_vcpu_insn_exec_cb(insn, execute, QEMU_PLUGIN_CB_NO_REGS,
                    GUINT_TO_POINTER(function_count + (word == begin_word ? 1 : 2)));
            }
        }
    }
}

static void finish(qemu_plugin_id_t id, void *unused)
{
    (void)id; (void)unused;
    if (!stopped) { end_us = g_get_monotonic_time(); report(); }
}

QEMU_PLUGIN_EXPORT int qemu_plugin_install(qemu_plugin_id_t id, const qemu_info_t *info,
                                          int argc, char **argv)
{
    char *sites = NULL;
    for (int i = 0; i < argc; i++) {
        if (g_str_has_prefix(argv[i], "sites=")) { sites = argv[i] + 6; }
        else if (g_str_has_prefix(argv[i], "out=")) { output = g_strdup(argv[i] + 4); }
        else if (g_str_has_prefix(argv[i], "begin=")) { begin_word = g_ascii_strtoull(argv[i]+6, NULL, 16); }
        else if (g_str_has_prefix(argv[i], "end=")) { end_word = g_ascii_strtoull(argv[i]+4, NULL, 16); }
        else if (g_str_has_prefix(argv[i], "begin_pc=")) { begin_pc = g_ascii_strtoull(argv[i]+9, NULL, 16); }
        else if (g_str_has_prefix(argv[i], "end_pc=")) { end_pc = g_ascii_strtoull(argv[i]+7, NULL, 16); }
        else { return -1; }
    }
    if (!sites || !output || !begin_word || !end_word || begin_word == end_word ||
        (strcmp(info->target_name, "riscv64") && strcmp(info->target_name, "loongarch64"))) {
        return -1;
    }
    gchar *data;
    if (!g_file_get_contents(sites, &data, NULL, NULL)) { return -1; }
    gchar **lines = g_strsplit(data, "\n", -1);
    GArray *table = g_array_new(false, false, sizeof(Function));
    for (unsigned int i = 0; lines[i] && *lines[i]; i++) {
        char *end;
        Function f;
        f.start = g_ascii_strtoull(lines[i], &end, 16);
        f.size = g_ascii_strtoull(end, NULL, 16);
        if (!f.start || !f.size || (table->len &&
            f.start <= g_array_index(table, Function, table->len - 1).start)) { return -1; }
        g_array_append_val(table, f);
    }
    g_strfreev(lines); g_free(data);
    function_count = table->len;
    if (!function_count || function_count > 2000000) { return -1; }
    functions = (Function *)g_array_free(table, false);
    cpu_count = info->system_emulation ? info->system.max_vcpus : 1;
    if (!cpu_count) { return -1; }
    cpus = aligned_alloc(64, sizeof(Cpu) * cpu_count);
    if (!cpus) { return -1; }
    memset(cpus, 0, sizeof(Cpu) * cpu_count);
    for (unsigned int i = 0; i < cpu_count; i++) { atomic_init(&cpus[i].busy, false); }
    qemu_plugin_register_vcpu_init_cb(id, init_cpu);
    qemu_plugin_register_vcpu_tb_trans_cb(id, translate);
    qemu_plugin_register_atexit_cb(id, finish, NULL);
    return 0;
}
