#![no_std]

/// Linux cooked syscall tracepoint header size.
pub const SYSCALL_ID_OFFSET: usize = 8;
/// getpgid uses the asm-generic number on both supported architectures.
pub const GETPGID: u32 = 155;
pub const SYSCALLS: u32 = 1024;
/// Per-syscall fields: entries, sampled completions, total nanoseconds, maximum nanoseconds.
pub type Counters = [u64; 4];
/// Per-thread sample: syscall id, entry timestamp, and controlled expected return.
pub type Pending = [u64; 3];
pub const GATE: u32 = 0;
pub const EXCLUDED_TID: u32 = 1;
pub const SAMPLE_MASK: u32 = 2;
pub const LATENCY: u32 = 3;
pub const SELF_TEST: u32 = 4;

/// Expected controlled getpgid return value.
pub const EXPECTED_GETPGID: u32 = 5;
