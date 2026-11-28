/* SPDX-License-Identifier: Apache-2.0 */
/* QEMU 10.0.2 API v4: count selected entries within explicit guest markers. */
#include <glib.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <qemu-plugin.h>

QEMU_PLUGIN_EXPORT int qemu_plugin_version = QEMU_PLUGIN_VERSION;

enum Event {
    IRQ, TIMER, IPI, FAULT, NATIVE_TIMER, SBI_TIMER,
    IRQ_TIMER, IRQ_IPI, IRQ_EXTERNAL, IRQ_OTHER, EVENT_COUNT,
    BEGIN = EVENT_COUNT + 1, END
};
static const char *names[EVENT_COUNT] = {
    "irq_total", "timer_handler", "ipi_handler", "fault_attempt",
    "native_timer_write", "sbi_timer_call", "irq_timer", "irq_ipi",
    "irq_external", "irq_other"
};
typedef struct {
    uint64_t count[EVENT_COUNT];
    struct qemu_plugin_register *arg0, *arg7;
    GByteArray *scratch;
} Cpu;
static Cpu *cpus;
static unsigned int cpu_count;
static uint64_t points[4];
static uint32_t begin_word, end_word;
static bool riscv, started, stopped, active;
static GRWLock gate;
static char *output;
static gint64 start_us, end_us;

static uint64_t read_reg(Cpu *cpu, struct qemu_plugin_register *reg)
{
    uint64_t value;
    g_byte_array_set_size(cpu->scratch, 0);
    if (!reg || qemu_plugin_read_register(reg, cpu->scratch) != 8) {
        g_error("arch-events: cannot read required 64-bit register");
    }
    memcpy(&value, cpu->scratch->data, 8);
    return GUINT64_FROM_LE(value);
}

/* Called under the writer lock, so every in-flight event has completed. */
static void report(void)
{
    GString *json = g_string_new(NULL);
    g_string_append_printf(json,
        "{\"version\":1,\"started\":%s,\"stopped\":%s,\"host_window_s\":%.6f,\"cpus\":[",
        started ? "true" : "false", stopped ? "true" : "false",
        (end_us - start_us) / 1000000.0);
    for (unsigned int cpu = 0; cpu < cpu_count; cpu++) {
        g_string_append_printf(json, "%s{\"cpu\":%u", cpu ? "," : "", cpu);
        for (unsigned int event = 0; event < EVENT_COUNT; event++) {
            g_string_append_printf(json, ",\"%s\":%" PRIu64,
                                   names[event], cpus[cpu].count[event]);
        }
        g_string_append(json, "}");
    }
    g_string_append(json, "]}\n");
    GError *error = NULL;
    if (!g_file_set_contents(output, json->str, json->len, &error)) {
        g_error("arch-events: cannot save report: %s", error->message);
    }
    g_string_free(json, true);
}

static void execute(unsigned int index, void *userdata)
{
    enum Event event = GPOINTER_TO_UINT(userdata);
    if (index >= cpu_count) {
        g_error("arch-events: unexpected vCPU index");
    }
    if (event == BEGIN || event == END) {
        g_rw_lock_writer_lock(&gate);
        if (event == BEGIN) {
            if (started || stopped) {
                g_error("arch-events: repeated start marker");
            }
            started = active = true;
            start_us = g_get_monotonic_time();
        } else {
            if (!started || stopped) {
                g_error("arch-events: unmatched stop marker");
            }
            active = false;
            stopped = true;
            end_us = g_get_monotonic_time();
            report();
        }
        g_rw_lock_writer_unlock(&gate);
        return;
    }
    g_rw_lock_reader_lock(&gate);
    if (active) {
        Cpu *cpu = &cpus[index];
        if (event != SBI_TIMER || read_reg(cpu, cpu->arg7) == 0x54494d45) {
            cpu->count[event]++;
        }
        if (event == IRQ) {
            uint64_t vector = read_reg(cpu, cpu->arg0);
            enum Event kind;
            if (riscv) {
                kind = vector == (UINT64_C(1) << 63 | 5) ? IRQ_TIMER :
                       vector == (UINT64_C(1) << 63 | 1) ? IRQ_IPI :
                       vector == (UINT64_C(1) << 63 | 9) ? IRQ_EXTERNAL : IRQ_OTHER;
            } else {
                kind = vector == 11 ? IRQ_TIMER : vector == 12 ? IRQ_IPI :
                       vector >= 2 && vector <= 9 ? IRQ_EXTERNAL : IRQ_OTHER;
            }
            cpu->count[kind]++;
        }
    }
    g_rw_lock_reader_unlock(&gate);
}

static void init_cpu(qemu_plugin_id_t id, unsigned int index)
{
    (void)id;
    if (index >= cpu_count) {
        g_error("arch-events: CPU capacity exceeded");
    }
    Cpu *cpu = &cpus[index];
    cpu->scratch = g_byte_array_new();
    GArray *registers = qemu_plugin_get_registers();
    for (unsigned int i = 0; i < registers->len; i++) {
        qemu_plugin_reg_descriptor *reg = &g_array_index(registers, qemu_plugin_reg_descriptor, i);
        if (!strcmp(reg->name, "a0") || !strcmp(reg->name, riscv ? "x10" : "r4")) {
            cpu->arg0 = reg->handle;
        }
        if (!strcmp(reg->name, "a7") || !strcmp(reg->name, riscv ? "x17" : "r11")) {
            cpu->arg7 = reg->handle;
        }
    }
    g_array_free(registers, true);
    if (!cpu->arg0 || (riscv && !cpu->arg7)) {
        g_error("arch-events: ABI argument registers unavailable");
    }
}

static void translate(qemu_plugin_id_t id, struct qemu_plugin_tb *tb)
{
    (void)id;
    size_t count = qemu_plugin_tb_n_insns(tb);
    for (size_t i = 0; i < count; i++) {
        struct qemu_plugin_insn *insn = qemu_plugin_tb_get_insn(tb, i);
        uint64_t pc = qemu_plugin_insn_vaddr(insn);
        enum Event event = EVENT_COUNT;
        for (unsigned int site = 0; site < 4; site++) {
            if (pc == points[site]) {
                event = site;
                break;
            }
        }
        if (qemu_plugin_insn_size(insn) == 4 &&
            (pc == 0x10000 || (riscv && pc >= UINT64_C(0xffffffff80000000)))) {
            uint32_t word;
            if (qemu_plugin_insn_data(insn, &word, sizeof(word)) != sizeof(word)) {
                g_error("arch-events: short instruction read");
            }
            word = GUINT32_FROM_LE(word);
            if (pc == 0x10000 && word == begin_word) {
                event = BEGIN;
            } else if (pc == 0x10000 && word == end_word) {
                event = END;
            } else if (riscv && word == 0x00000073) {
                event = SBI_TIMER;
            } else if (riscv && (word & 0xfff0707f) == 0x14d01073) {
                event = NATIVE_TIMER;
            }
        }
        if (event != EVENT_COUNT) {
            enum qemu_plugin_cb_flags flags = event == IRQ || event == SBI_TIMER ?
                                             QEMU_PLUGIN_CB_R_REGS : QEMU_PLUGIN_CB_NO_REGS;
            qemu_plugin_register_vcpu_insn_exec_cb(insn, execute, flags, GUINT_TO_POINTER(event));
        }
    }
}

static void finish(qemu_plugin_id_t id, void *userdata)
{
    (void)id;
    (void)userdata;
    g_rw_lock_writer_lock(&gate);
    if (!stopped) {
        end_us = g_get_monotonic_time();
        report();
    }
    g_rw_lock_writer_unlock(&gate);
}

QEMU_PLUGIN_EXPORT int qemu_plugin_install(qemu_plugin_id_t id,
                                          const qemu_info_t *info,
                                          int argc, char **argv)
{
    if (!info->system_emulation || info->system.max_vcpus <= 0) {
        return -1;
    }
    riscv = !strcmp(info->target_name, "riscv64");
    if (!riscv && strcmp(info->target_name, "loongarch64")) {
        return -1;
    }
    const char *keys[] = {"irq=", "timer=", "ipi=", "fault="};
    for (int i = 0; i < argc; i++) {
        bool found = false;
        for (unsigned int site = 0; site < 4; site++) {
            if (g_str_has_prefix(argv[i], keys[site])) {
                points[site] = g_ascii_strtoull(argv[i] + strlen(keys[site]), NULL, 16);
                found = true;
            }
        }
        if (g_str_has_prefix(argv[i], "begin=")) {
            begin_word = g_ascii_strtoull(argv[i] + 6, NULL, 16);
        } else if (g_str_has_prefix(argv[i], "end=")) {
            end_word = g_ascii_strtoull(argv[i] + 4, NULL, 16);
        } else if (g_str_has_prefix(argv[i], "out=")) {
            output = g_strdup(argv[i] + 4);
        } else if (!found) {
            return -1;
        }
    }
    if (!output || !begin_word || !end_word || begin_word == end_word) {
        return -1;
    }
    for (unsigned int site = 0; site < 4; site++) {
        if (!points[site]) {
            return -1;
        }
    }
    cpu_count = info->system.max_vcpus;
    cpus = g_new0(Cpu, cpu_count);
    g_rw_lock_init(&gate);
    qemu_plugin_register_vcpu_init_cb(id, init_cpu);
    qemu_plugin_register_vcpu_tb_trans_cb(id, translate);
    qemu_plugin_register_atexit_cb(id, finish, NULL);
    return 0;
}
