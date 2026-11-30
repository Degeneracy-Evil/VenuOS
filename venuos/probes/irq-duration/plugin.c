/* SPDX-License-Identifier: Apache-2.0 */
/* Pair selected nonblocking IRQ function entries and returns on each vCPU. */
#define _POSIX_C_SOURCE 200809L
#include <glib.h>
#include <inttypes.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <qemu-plugin.h>

QEMU_PLUGIN_EXPORT int qemu_plugin_version = QEMU_PLUGIN_VERSION;
#define MAX_FUNCTIONS 16
#define MAX_PATHS 256
#define MAX_DEPTH 32
#define MAX_SITES 256

typedef struct { uint64_t pc; unsigned int fn, exit; } Site;
typedef struct {
    unsigned int fn, parent;
    uint64_t entries, completed, cpu_ns, raw_cpu_ns, wall_ns, self_cpu_ns;
    uint64_t min_ns, max_ns, histogram[64];
} Path;
typedef struct { unsigned int path; uint64_t sp, ra, cpu, raw, wall; } Frame;
typedef struct {
    struct qemu_plugin_register *ra, *sp;
    GByteArray *scratch;
    unsigned int depth, path_count;
    uint64_t overhead_cpu, overhead_wall, last_cpu, callbacks;
    Frame frames[MAX_DEPTH];
    Path paths[MAX_PATHS];
} Cpu;

static Cpu *cpus;
static unsigned int cpu_count, site_count;
static Site sites[MAX_SITES];
static atomic_bool active, started, stopped;
static bool loongarch;
static uint64_t begin_pc = 0x10000, end_pc = 0x10000, start_ns, stop_ns;
static uint32_t begin_word, end_word;
static char *output;
static qemu_plugin_u64 enabled;

static uint64_t now(clockid_t clock)
{
    struct timespec ts;
    if (clock_gettime(clock, &ts)) { g_error("irq-duration: clock failed"); }
    return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static uint64_t reg_value(Cpu *cpu, struct qemu_plugin_register *reg)
{
    uint64_t value;
    g_byte_array_set_size(cpu->scratch, 0);
    if (qemu_plugin_read_register(reg, cpu->scratch) != 8) {
        g_error("irq-duration: register read failed");
    }
    memcpy(&value, cpu->scratch->data, 8);
    return GUINT64_FROM_LE(value);
}

static void marker(unsigned int index, void *data)
{
    (void)index;
    if (GPOINTER_TO_UINT(data) == 1) {
        if (atomic_exchange(&started, true)) { g_error("irq-duration: repeated begin"); }
        start_ns = now(CLOCK_MONOTONIC);
        atomic_store(&active, true);
    } else {
        if (!atomic_load(&started) || atomic_exchange(&stopped, true)) {
            g_error("irq-duration: unmatched end");
        }
        atomic_store(&active, false);
        stop_ns = now(CLOCK_MONOTONIC);
        /* Existing roots drain normally. Waiting here could deadlock guest IPIs. */
    }
}

static void execute(unsigned int index, void *data)
{
    Site *site = data;
    Cpu *cpu = &cpus[index];
    if (site->exit == 2 && (!cpu->depth || cpu->paths[cpu->frames[cpu->depth - 1].path].fn != site->fn)) { return; }
    if (!cpu->depth && (site->fn || site->exit || !atomic_load(&active))) { return; }
    uint64_t raw = now(CLOCK_THREAD_CPUTIME_ID), wall_raw = now(CLOCK_MONOTONIC);
    uint64_t adjusted = raw - cpu->overhead_cpu, wall = wall_raw - cpu->overhead_wall;
    if (cpu->depth) {
        if (adjusted < cpu->last_cpu) { g_error("irq-duration: nonmonotonic clock"); }
        cpu->paths[cpu->frames[cpu->depth - 1].path].self_cpu_ns += adjusted - cpu->last_cpu;
    }
    uint64_t sp = reg_value(cpu, cpu->sp), ra = reg_value(cpu, cpu->ra);
    if (!site->exit) {
        unsigned int parent = cpu->depth ? cpu->frames[cpu->depth - 1].path + 1 : 0;
        unsigned int path;
        for (path = 0; path < cpu->path_count; path++) {
            if (cpu->paths[path].fn == site->fn && cpu->paths[path].parent == parent) { break; }
        }
        if (path == cpu->path_count) {
            if (path == MAX_PATHS) { g_error("irq-duration: path capacity exceeded"); }
            cpu->paths[path] = (Path){.fn = site->fn, .parent = parent, .min_ns = UINT64_MAX};
            cpu->path_count++;
        }
        if (cpu->depth == MAX_DEPTH) { g_error("irq-duration: stack capacity exceeded"); }
        cpu->paths[path].entries++;
        cpu->frames[cpu->depth++] = (Frame){path, sp, ra, adjusted, raw, wall};
        qemu_plugin_u64_set(enabled, index, 1);
    } else {
        Frame *frame = &cpu->frames[cpu->depth - 1];
        Path *path = &cpu->paths[frame->path];
        if (path->fn != site->fn || frame->sp != sp || frame->ra != ra) {
            g_error("irq-duration: unmatched return cpu=%u fn=%u top=%u sp=%" PRIx64 "/%" PRIx64
                    " ra=%" PRIx64 "/%" PRIx64, index, site->fn, path->fn, sp, frame->sp, ra, frame->ra);
        }
        uint64_t duration = adjusted - frame->cpu;
        path->completed++;
        path->cpu_ns += duration;
        path->raw_cpu_ns += raw - frame->raw;
        path->wall_ns += wall - frame->wall;
        path->min_ns = MIN(path->min_ns, duration);
        path->max_ns = MAX(path->max_ns, duration);
        unsigned int bucket = duration ? 63u - __builtin_clzll(duration) : 0;
        path->histogram[bucket]++;
        cpu->depth--;
        if (!cpu->depth) { qemu_plugin_u64_set(enabled, index, 0); }
    }
    cpu->last_cpu = adjusted;
    cpu->callbacks++;
    cpu->overhead_wall += now(CLOCK_MONOTONIC) - wall_raw;
    cpu->overhead_cpu += now(CLOCK_THREAD_CPUTIME_ID) - raw;
}

static void init_cpu(qemu_plugin_id_t id, unsigned int index)
{
    (void)id;
    if (index >= cpu_count) { g_error("irq-duration: CPU capacity exceeded"); }
    Cpu *cpu = &cpus[index];
    cpu->scratch = g_byte_array_new();
    GArray *regs = qemu_plugin_get_registers();
    for (unsigned int i = 0; i < regs->len; i++) {
        qemu_plugin_reg_descriptor *r = &g_array_index(regs, qemu_plugin_reg_descriptor, i);
        if (!strcmp(r->name, "ra") || !strcmp(r->name, loongarch ? "r1" : "x1")) { cpu->ra = r->handle; }
        if (!strcmp(r->name, "sp") || !strcmp(r->name, loongarch ? "r3" : "x2")) { cpu->sp = r->handle; }
    }
    g_array_free(regs, true);
    if (!cpu->ra || !cpu->sp) { g_error("irq-duration: RA/SP unavailable"); }
}

static void translate(qemu_plugin_id_t id, struct qemu_plugin_tb *tb)
{
    (void)id;
    for (size_t i = 0; i < qemu_plugin_tb_n_insns(tb); i++) {
        struct qemu_plugin_insn *insn = qemu_plugin_tb_get_insn(tb, i);
        uint64_t pc = qemu_plugin_insn_vaddr(insn);
        for (unsigned int s = 0; s < site_count; s++) {
            if (sites[s].pc != pc) { continue; }
            if (!sites[s].fn && !sites[s].exit) {
                qemu_plugin_register_vcpu_insn_exec_cb(insn, execute, QEMU_PLUGIN_CB_R_REGS, &sites[s]);
            } else {
                qemu_plugin_register_vcpu_insn_exec_cond_cb(insn, execute, QEMU_PLUGIN_CB_R_REGS,
                    QEMU_PLUGIN_COND_NE, enabled, 0, &sites[s]);
            }
        }
        if ((pc == begin_pc || pc == end_pc) && qemu_plugin_insn_size(insn) == 4) {
            uint32_t word;
            if (qemu_plugin_insn_data(insn, &word, 4) != 4) { g_error("short marker read"); }
            word = GUINT32_FROM_LE(word);
            if ((pc == begin_pc && word == begin_word) || (pc == end_pc && word == end_word)) {
                qemu_plugin_register_vcpu_insn_exec_cb(insn, marker, QEMU_PLUGIN_CB_NO_REGS,
                                                     GUINT_TO_POINTER(word == begin_word ? 1 : 2));
            }
        }
    }
}

static void finish(qemu_plugin_id_t id, void *unused)
{
    (void)id; (void)unused;
    GString *json = g_string_new(NULL);
    g_string_append_printf(json, "{\"version\":1,\"started\":%s,\"stopped\":%s,\"host_window_s\":%.9f,\"cpus\":[",
        started ? "true" : "false", stopped ? "true" : "false", (stop_ns - start_ns) / 1e9);
    for (unsigned int i = 0; i < cpu_count; i++) {
        Cpu *c = &cpus[i];
        g_string_append_printf(json, "%s{\"cpu\":%u,\"depth\":%u,\"callbacks\":%" PRIu64
            ",\"probe_cpu_ns\":%" PRIu64 ",\"paths\":[", i ? "," : "", i, c->depth, c->callbacks, c->overhead_cpu);
        for (unsigned int j = 0; j < c->path_count; j++) {
            Path *p = &c->paths[j];
            g_string_append_printf(json, "%s{\"id\":%u,\"fn\":%u,\"parent\":%u,\"entries\":%" PRIu64
                ",\"completed\":%" PRIu64 ",\"cpu_ns\":%" PRIu64 ",\"raw_cpu_ns\":%" PRIu64
                ",\"wall_ns\":%" PRIu64 ",\"self_cpu_ns\":%" PRIu64 ",\"min_ns\":%" PRIu64
                ",\"max_ns\":%" PRIu64 ",\"histogram\":[", j ? "," : "", j, p->fn, p->parent,
                p->entries, p->completed, p->cpu_ns, p->raw_cpu_ns, p->wall_ns, p->self_cpu_ns, p->min_ns, p->max_ns);
            for (unsigned int k = 0; k < 64; k++) { g_string_append_printf(json, "%s%" PRIu64, k ? "," : "", p->histogram[k]); }
            g_string_append(json, "]}");
        }
        g_string_append(json, "]}");
    }
    g_string_append(json, "]}\n");
    if (!g_file_set_contents(output, json->str, json->len, NULL)) { g_error("irq-duration: output failed"); }
    g_string_free(json, true);
}

QEMU_PLUGIN_EXPORT int qemu_plugin_install(qemu_plugin_id_t id, const qemu_info_t *info, int argc, char **argv)
{
    char *input = NULL;
    for (int i = 0; i < argc; i++) {
        if (g_str_has_prefix(argv[i], "sites=")) { input = argv[i] + 6; }
        else if (g_str_has_prefix(argv[i], "out=")) { output = g_strdup(argv[i] + 4); }
        else if (g_str_has_prefix(argv[i], "begin=")) { begin_word = g_ascii_strtoull(argv[i]+6, NULL, 16); }
        else if (g_str_has_prefix(argv[i], "end=")) { end_word = g_ascii_strtoull(argv[i]+4, NULL, 16); }
        else if (g_str_has_prefix(argv[i], "begin_pc=")) { begin_pc = g_ascii_strtoull(argv[i]+9, NULL, 16); }
        else if (g_str_has_prefix(argv[i], "end_pc=")) { end_pc = g_ascii_strtoull(argv[i]+7, NULL, 16); }
        else { return -1; }
    }
    loongarch = !strcmp(info->target_name, "loongarch64");
    if (!input || !output || !begin_word || !end_word ||
        (!loongarch && strcmp(info->target_name, "riscv64"))) { return -1; }
    gchar *text;
    if (!g_file_get_contents(input, &text, NULL, NULL)) { return -1; }
    gchar **lines = g_strsplit(text, "\n", -1);
    for (unsigned int i = 0; lines[i] && *lines[i]; i++) {
        unsigned int fn, exit;
        uint64_t pc;
        if (sscanf(lines[i], "%x %u %" SCNx64, &exit, &fn, &pc) != 3 || exit > 2 ||
            fn >= MAX_FUNCTIONS || site_count == MAX_SITES) { return -1; }
        sites[site_count++] = (Site){pc, fn, exit};
    }
    g_strfreev(lines); g_free(text);
    cpu_count = info->system_emulation ? info->system.max_vcpus : 1;
    if (!site_count || !cpu_count) { return -1; }
    cpus = g_new0(Cpu, cpu_count);
    struct qemu_plugin_scoreboard *score = qemu_plugin_scoreboard_new(sizeof(uint64_t));
    enabled = qemu_plugin_scoreboard_u64(score);
    qemu_plugin_register_vcpu_init_cb(id, init_cpu);
    qemu_plugin_register_vcpu_tb_trans_cb(id, translate);
    qemu_plugin_register_atexit_cb(id, finish, NULL);
    return 0;
}
