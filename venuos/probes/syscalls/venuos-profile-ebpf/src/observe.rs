use aya_ebpf::{
    helpers::{bpf_get_current_pid_tgid, bpf_ktime_get_ns},
    macros::{map, tracepoint},
    maps::{HashMap, PerfEventArray},
    programs::TracePointContext,
};
use venuos_profile_common::{EVENT_FORK, EXCLUDED_TID, Event, GATE, OBSERVE, TREE};

#[map]
static TARGETS: HashMap<u64, u64> = HashMap::with_max_entries(65536, 0);
#[map]
static EVENTS: PerfEventArray<Event> = PerfEventArray::new(0);

pub(super) fn selected(runtime_id: u64) -> bool {
    if super::config(TREE) == 0 {
        return true;
    }
    // SAFETY: only membership is inspected; no map reference survives a helper.
    unsafe { TARGETS.get(runtime_id).is_some() }
}

fn tracked(runtime_id: u64) -> bool {
    // SAFETY: copy membership only; the map owns its stable key storage.
    unsafe { TARGETS.get(runtime_id).is_some() }
}

pub(super) fn output(ctx: &impl aya_ebpf::EbpfContext, event: Event) {
    if super::config(OBSERVE) != 0 {
        // SAFETY: Aya's pinned PerfEventArray is repr(transparent) over its
        // MapDef, so this is the same map relocation as its output() wrapper.
        // The fully initialized fixed-size Event has no padding, is readable
        // for the synchronous helper, and is not retained. Check the helper
        // result too: Aya's output() discards it, and a final dropped event
        // need not be followed by a record carrying PERF_RECORD_LOST.
        let result = unsafe {
            aya_ebpf::helpers::bpf_perf_event_output(
                ctx.as_ptr(),
                core::ptr::from_ref(&EVENTS).cast_mut().cast(),
                u64::from(u32::MAX),
                core::ptr::from_ref(&event).cast_mut().cast(),
                core::mem::size_of::<Event>() as u64,
            )
        };
        if result != 0 {
            super::lost(0);
        }
    }
}

#[tracepoint]
pub fn profile_fork(ctx: TracePointContext) -> u32 {
    if super::config(GATE) == 0 {
        return 0;
    }
    // SAFETY: extended sched_process_fork has four fixed u64 fields after its
    // common header. The original first two fields remain unchanged.
    let Ok([parent, child, child_runtime, parent_runtime]) =
        (unsafe { ctx.read_at::<[u64; 4]>(8) })
    else {
        super::lost(1);
        return 0;
    };
    if parent != super::config(EXCLUDED_TID) && !selected(parent_runtime) {
        return 0;
    }
    if TARGETS.insert(child_runtime, child, 0).is_err() {
        super::lost(0);
        return 0;
    }
    // SAFETY: these helpers take no pointers, in the parent's syscall context.
    let identity = bpf_get_current_pid_tgid();
    let timestamp_ns = unsafe { bpf_ktime_get_ns() };
    output(
        &ctx,
        Event {
            kind: EVENT_FORK,
            timestamp_ns,
            identity,
            subject: child_runtime,
            values: [parent, child, parent_runtime, 0, 0, 0, 0, 0],
            stack: [0; 8],
        },
    );
    0
}

#[tracepoint]
pub fn profile_exec(ctx: TracePointContext) -> u32 {
    if super::config(GATE) == 0 {
        return 0;
    }
    // SAFETY: versioned exec record has five u64 values then a 64-byte path.
    let (Ok([timestamp_ns, subject, identity, entry, truncated]), Ok(path)) =
        (unsafe { (ctx.read_at::<[u64; 5]>(8), ctx.read_at::<[u64; 8]>(48)) })
    else {
        super::lost(1);
        return 0;
    };
    if !tracked(subject) {
        return 0;
    }
    output(
        &ctx,
        Event {
            kind: 6,
            timestamp_ns,
            identity,
            subject,
            values: [entry, truncated, 0, 0, 0, 0, 0, 0],
            stack: path,
        },
    );
    0
}
