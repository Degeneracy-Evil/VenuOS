/* SPDX-License-Identifier: Apache-2.0 */
/* RV64 system-emulation observations inside an explicit guest window.
 * Parent clone returns are keyed by root PPN, SP, TP and continuation PC;
 * child return zero never consumes the parent's pending observation. */
#include <glib.h>
#include <inttypes.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <qemu-plugin.h>

QEMU_PLUGIN_EXPORT int qemu_plugin_version = QEMU_PLUGIN_VERSION;
enum { PRIV, A7, A0, A1, A2, A3, SP, TP, SATP, NREG };
enum { UNUSED, SFENCE_ALL, SFENCE_PAGE, SINVAL_ALL, SINVAL_PAGE, FENCE_I, NKIND };
typedef struct {
    atomic_bool busy;
    struct qemu_plugin_register *regs[NREG];
    GByteArray *scratch;
    uint64_t syscalls[512], overflow, by_priv[4], instructions[4][NKIND];
    uint64_t clone3_unreadable, clone3_short, returns, ignored_child_returns;
    GHashTable *mmap_flags;
} Cpu;
typedef struct { uint64_t pc; atomic_bool interesting; } ReturnSite;
typedef struct { uint64_t root, sp, tp, pc; } PendingKey;
typedef struct { int kind; uint64_t flags; bool known; } Pending;
typedef struct { uint64_t entries, successes, failures; GHashTable *errors; } Outcome;
static Cpu *cpus;
static unsigned int cpu_count;
static atomic_bool active, started, stopped;
static atomic_uint pending_count;
static uint64_t begin_pc = 0x10000, end_pc = 0x10000, collisions;
static gint64 start_us, end_us;
static char *output;
static GMutex sites_lock, pending_lock;
static GHashTable *return_sites, *pending, *outcomes[2];

static uint64_t reg_read(Cpu *cpu, int slot)
{
    uint64_t value;
    g_byte_array_set_size(cpu->scratch, 0);
    if (qemu_plugin_read_register(cpu->regs[slot], cpu->scratch) != 8) {
        g_error("syscall observation: RV64 register read failed");
    }
    memcpy(&value, cpu->scratch->data, 8);
    return GUINT64_FROM_LE(value);
}

static void increment(GHashTable *table, uint64_t key)
{
    uint64_t *count = g_hash_table_lookup(table, &key);
    if (!count) {
        uint64_t *owned = g_new(uint64_t, 1);
        *owned = key;
        count = g_new0(uint64_t, 1);
        g_hash_table_insert(table, owned, count);
    }
    (*count)++;
}

static Outcome *outcome(int kind, uint64_t flags)
{
    Outcome *record = g_hash_table_lookup(outcomes[kind], &flags);
    if (!record) {
        uint64_t *owned = g_new(uint64_t, 1);
        *owned = flags;
        record = g_new0(Outcome, 1);
        record->errors = g_hash_table_new_full(g_int64_hash, g_int64_equal, g_free, g_free);
        g_hash_table_insert(outcomes[kind], owned, record);
    }
    return record;
}

static PendingKey current_key(Cpu *cpu, uint64_t pc)
{
    PendingKey key = { reg_read(cpu, SATP) & ((UINT64_C(1) << 44) - 1),
                       reg_read(cpu, SP), reg_read(cpu, TP), pc };
    return key;
}

static ReturnSite *return_site(uint64_t pc)
{
    ReturnSite *site = g_hash_table_lookup(return_sites, &pc);
    if (!site) {
        site = g_new0(ReturnSite, 1);
        site->pc = pc;
        atomic_init(&site->interesting, false);
        g_hash_table_insert(return_sites, &site->pc, site);
    }
    return site;
}

static void observe_return(unsigned int index, void *userdata)
{
    ReturnSite *site = userdata;
    if (!atomic_load(&site->interesting) || !atomic_load(&pending_count)) {
        return;
    }
    Cpu *cpu = &cpus[index];
    atomic_store(&cpu->busy, true);
    if (atomic_load(&active) && reg_read(cpu, PRIV) == 0) {
        PendingKey key = current_key(cpu, site->pc);
        GBytes *bytes = g_bytes_new_static(&key, sizeof(key));
        g_mutex_lock(&pending_lock);
        Pending *entry = g_hash_table_lookup(pending, bytes);
        if (entry) {
            int64_t result = (int64_t)reg_read(cpu, A0);
            if (result == 0) {
                cpu->ignored_child_returns++;
            } else {
                if (entry->known) {
                    Outcome *record = outcome(entry->kind, entry->flags);
                    if (result > 0) {
                        record->successes++;
                    } else {
                        record->failures++;
                        increment(record->errors, UINT64_C(0) - (uint64_t)result);
                    }
                }
                cpu->returns++;
                g_hash_table_remove(pending, bytes);
                atomic_fetch_sub(&pending_count, 1);
            }
        }
        g_mutex_unlock(&pending_lock);
        g_bytes_unref(bytes);
    }
    atomic_store(&cpu->busy, false);
}

static void observe_ecall(unsigned int index, void *userdata)
{
    ReturnSite *site = userdata;
    Cpu *cpu = &cpus[index];
    atomic_store(&cpu->busy, true);
    if (atomic_load(&active)) {
        uint64_t privilege = reg_read(cpu, PRIV);
        if (privilege > 3) { g_error("unexpected RV privilege"); }
        cpu->by_priv[privilege]++;
        if (privilege == 0) {
            uint64_t number = reg_read(cpu, A7);
            if (number < 512) { cpu->syscalls[number]++; } else { cpu->overflow++; }
            if (number == 222) {
                uint64_t key = ((reg_read(cpu, A2) & UINT32_MAX) << 32)
                               | (reg_read(cpu, A3) & UINT32_MAX);
                increment(cpu->mmap_flags, key);
            }
            if (number == 220 || number == 435) {
                uint64_t flags = reg_read(cpu, A0);
                bool known = true;
                int kind = number == 435;
                if (kind) {
                    uint64_t size = reg_read(cpu, A1);
                    if (size < 8) {
                        known = false;
                        cpu->clone3_short++;
                    } else {
                        g_byte_array_set_size(cpu->scratch, 0);
                        known = qemu_plugin_read_memory_vaddr(flags, cpu->scratch, 8);
                        if (known) {
                            memcpy(&flags, cpu->scratch->data, 8);
                            flags = GUINT64_FROM_LE(flags);
                        } else {
                            cpu->clone3_unreadable++;
                        }
                    }
                }
                PendingKey key = current_key(cpu, site->pc);
                Pending *entry = g_new(Pending, 1);
                *entry = (Pending){ kind, flags, known };
                GBytes *bytes = g_bytes_new(&key, sizeof(key));
                g_mutex_lock(&pending_lock);
                if (g_hash_table_contains(pending, bytes)) {
                    collisions++;
                } else {
                    atomic_fetch_add(&pending_count, 1);
                }
                g_hash_table_replace(pending, bytes, entry);
                if (known) { outcome(kind, flags)->entries++; }
                g_mutex_unlock(&pending_lock);
                atomic_store(&site->interesting, true);
            }
        }
    }
    atomic_store(&cpu->busy, false);
}

static void observe_instruction(unsigned int index, void *userdata)
{
    Cpu *cpu = &cpus[index];
    atomic_store(&cpu->busy, true);
    if (atomic_load(&active)) {
        uint64_t privilege = reg_read(cpu, PRIV);
        if (privilege > 3) { g_error("unexpected RV privilege"); }
        cpu->instructions[privilege][(uintptr_t)userdata]++;
    }
    atomic_store(&cpu->busy, false);
}

static void print_histogram(GString *text, GHashTable *table)
{
    GHashTableIter iterator;
    gpointer key, value;
    bool comma = false;
    g_string_append_c(text, '[');
    g_hash_table_iter_init(&iterator, table);
    while (g_hash_table_iter_next(&iterator, &key, &value)) {
        g_string_append_printf(text, "%s{\"key\":\"0x%" PRIx64 "\",\"count\":%" PRIu64 "}",
                               comma ? "," : "", *(uint64_t *)key, *(uint64_t *)value);
        comma = true;
    }
    g_string_append_c(text, ']');
}

static void report(void)
{
    GString *text = g_string_new("{\"instruction_kinds\":[\"unused\",\"sfence_all\",\"sfence_page\",\"sinval_all\",\"sinval_page\",\"fence_i\"],");
    g_string_append_printf(text, "\"started\":%s,\"stopped\":%s,\"host_window_s\":%.6f,\"pending\":%u,\"collisions\":%" PRIu64 ",\"cpus\":[",
                           atomic_load(&started) ? "true" : "false", atomic_load(&stopped) ? "true" : "false",
                           (end_us - start_us) / 1000000.0, atomic_load(&pending_count), collisions);
    for (unsigned int i = 0; i < cpu_count; i++) {
        Cpu *cpu = &cpus[i];
        g_string_append_printf(text, "%s{\"cpu\":%u,\"syscalls\":[", i ? "," : "", i);
        bool comma = false;
        for (unsigned int n = 0; n < 512; n++) {
            if (cpu->syscalls[n]) {
                g_string_append_printf(text, "%s{\"nr\":%u,\"count\":%" PRIu64 "}", comma ? "," : "", n, cpu->syscalls[n]);
                comma = true;
            }
        }
        g_string_append_printf(text, "],\"overflow\":%" PRIu64 ",\"clone3_unreadable\":%" PRIu64 ",\"clone3_short\":%" PRIu64 ",\"returns\":%" PRIu64 ",\"ignored_child_returns\":%" PRIu64 ",\"ecall_by_priv\":[",
                               cpu->overflow, cpu->clone3_unreadable, cpu->clone3_short, cpu->returns, cpu->ignored_child_returns);
        for (unsigned int p = 0; p < 4; p++) {
            g_string_append_printf(text, "%s%" PRIu64, p ? "," : "", cpu->by_priv[p]);
        }
        g_string_append(text, "],\"instructions_by_priv\":[");
        for (unsigned int p = 0; p < 4; p++) {
            g_string_append_c(text, p ? ',' : ' ');
            g_string_append_c(text, '[');
            for (unsigned int k = 0; k < NKIND; k++) {
                g_string_append_printf(text, "%s%" PRIu64, k ? "," : "", cpu->instructions[p][k]);
            }
            g_string_append_c(text, ']');
        }
        g_string_append(text, "],\"mmap_prot_flags\":");
        print_histogram(text, cpu->mmap_flags);
        g_string_append_c(text, '}');
    }
    g_string_append(text, "],\"clone_outcomes\":[");
    g_mutex_lock(&pending_lock);
    bool comma = false;
    for (int kind = 0; kind < 2; kind++) {
        GHashTableIter iterator;
        gpointer key, value;
        g_hash_table_iter_init(&iterator, outcomes[kind]);
        while (g_hash_table_iter_next(&iterator, &key, &value)) {
            Outcome *record = value;
            g_string_append_printf(text, "%s{\"nr\":%d,\"flags\":\"0x%" PRIx64 "\",\"entries\":%" PRIu64 ",\"successes\":%" PRIu64 ",\"failures\":%" PRIu64 ",\"errors\":",
                                   comma ? "," : "", kind ? 435 : 220, *(uint64_t *)key,
                                   record->entries, record->successes, record->failures);
            print_histogram(text, record->errors);
            g_string_append_c(text, '}');
            comma = true;
        }
    }
    g_mutex_unlock(&pending_lock);
    g_string_append(text, "]}\n");
    GError *error = NULL;
    if (!g_file_set_contents(output, text->str, text->len, &error)) {
        g_error("syscall observation output: %s", error->message);
    }
    g_string_free(text, true);
}

static void marker(unsigned int index, void *userdata)
{
    (void)index;
    if (userdata) {
        if (atomic_load(&started) || atomic_load(&stopped)) { g_error("duplicate begin marker"); }
        start_us = g_get_monotonic_time();
        atomic_store(&started, true);
        atomic_store(&active, true);
    } else {
        if (!atomic_load(&started) || atomic_load(&stopped)) { g_error("unmatched end marker"); }
        atomic_store(&active, false);
        for (unsigned int i = 0; i < cpu_count; i++) {
            while (atomic_load(&cpus[i].busy)) { g_thread_yield(); }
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
        uint64_t pc = qemu_plugin_insn_vaddr(insn);
        /* Returning from ECALL starts a TB at the continuation PC. */
        if (i == 0) {
            g_mutex_lock(&sites_lock);
            ReturnSite *ret = g_hash_table_lookup(return_sites, &pc);
            if (ret) { qemu_plugin_register_vcpu_insn_exec_cb(insn, observe_return, QEMU_PLUGIN_CB_R_REGS, ret); }
            g_mutex_unlock(&sites_lock);
        }
        if (qemu_plugin_insn_size(insn) != 4) { continue; }
        uint32_t word;
        if (qemu_plugin_insn_data(insn, &word, 4) != 4) { g_error("short instruction"); }
        word = GUINT32_FROM_LE(word);
        if (pc == begin_pc && word == 0x5a100013) {
            qemu_plugin_register_vcpu_insn_exec_cb(insn, marker, QEMU_PLUGIN_CB_NO_REGS, (void *)1);
        } else if (pc == end_pc && word == 0x5a200013) {
            qemu_plugin_register_vcpu_insn_exec_cb(insn, marker, QEMU_PLUGIN_CB_NO_REGS, NULL);
        }
        if (word == 0x73) {
            g_mutex_lock(&sites_lock);
            ReturnSite *site = return_site(pc + 4);
            g_mutex_unlock(&sites_lock);
            qemu_plugin_register_vcpu_insn_exec_cb(insn, observe_ecall, QEMU_PLUGIN_CB_R_REGS, site);
        }
        unsigned int kind = 0;
        if ((word & UINT32_C(0xfe007fff)) == UINT32_C(0x12000073)) {
            kind = ((word >> 15) & 31) ? SFENCE_PAGE : SFENCE_ALL;
        } else if ((word & UINT32_C(0xfe007fff)) == UINT32_C(0x16000073)) {
            kind = ((word >> 15) & 31) ? SINVAL_PAGE : SINVAL_ALL;
        } else if ((word & 0x707f) == 0x100f) {
            kind = FENCE_I;
        }
        if (kind) { qemu_plugin_register_vcpu_insn_exec_cb(insn, observe_instruction, QEMU_PLUGIN_CB_R_REGS, (void *)(uintptr_t)kind); }
    }
}

static void init_cpu(qemu_plugin_id_t id, unsigned int index)
{
    (void)id;
    static const char *names[NREG] = { "priv", "a7", "a0", "a1", "a2", "a3", "sp", "tp", "satp" };
    Cpu *cpu = &cpus[index];
    cpu->scratch = g_byte_array_new();
    cpu->mmap_flags = g_hash_table_new_full(g_int64_hash, g_int64_equal, g_free, g_free);
    GArray *registers = qemu_plugin_get_registers();
    for (unsigned int i = 0; i < registers->len; i++) {
        qemu_plugin_reg_descriptor *reg = &g_array_index(registers, qemu_plugin_reg_descriptor, i);
        for (int slot = 0; slot < NREG; slot++) {
            if (!strcmp(reg->name, names[slot])) { cpu->regs[slot] = reg->handle; }
        }
    }
    g_array_free(registers, true);
    for (int slot = 0; slot < NREG; slot++) {
        if (!cpu->regs[slot]) { g_error("required register unavailable: %s", names[slot]); }
    }
}

static void finish(qemu_plugin_id_t id, void *unused)
{
    (void)id; (void)unused;
    if (!atomic_load(&stopped)) { end_us = g_get_monotonic_time(); }
    report();
}

QEMU_PLUGIN_EXPORT int qemu_plugin_install(qemu_plugin_id_t id, const qemu_info_t *info, int argc, char **argv)
{
    for (int i = 0; i < argc; i++) {
        if (g_str_has_prefix(argv[i], "out=")) { output = g_strdup(argv[i] + 4); }
        else if (g_str_has_prefix(argv[i], "begin_pc=")) { begin_pc = g_ascii_strtoull(argv[i] + 9, NULL, 16); }
        else if (g_str_has_prefix(argv[i], "end_pc=")) { end_pc = g_ascii_strtoull(argv[i] + 7, NULL, 16); }
        else { return -1; }
    }
    if (!output || !info->system_emulation || strcmp(info->target_name, "riscv64")) { return -1; }
    cpu_count = info->system.max_vcpus;
    if (!cpu_count || cpu_count > 256) { return -1; }
    cpus = g_new0(Cpu, cpu_count);
    return_sites = g_hash_table_new(g_int64_hash, g_int64_equal);
    pending = g_hash_table_new_full(g_bytes_hash, g_bytes_equal, (GDestroyNotify)g_bytes_unref, g_free);
    for (int i = 0; i < 2; i++) { outcomes[i] = g_hash_table_new(g_int64_hash, g_int64_equal); }
    for (unsigned int i = 0; i < cpu_count; i++) { atomic_init(&cpus[i].busy, false); }
    qemu_plugin_register_vcpu_init_cb(id, init_cpu);
    qemu_plugin_register_vcpu_tb_trans_cb(id, translate);
    qemu_plugin_register_atexit_cb(id, finish, NULL);
    return 0;
}
