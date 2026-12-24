//! BSD process accounting (Linux acct_v3), one output per PID namespace.
use alloc::sync::Arc;

use super::{PidNamespace, ProcessCpuTime, UserTaskRef};
use crate::sync::Mutex;

#[derive(Default)]
pub(crate) struct AccountingFile(Mutex<Option<Arc<ax_fs_ng::File>>>);

impl PidNamespace {
    pub(crate) fn set_accounting_file(&self, file: Option<ax_fs_ng::File>) {
        let new = file.map(Arc::new);
        let old = core::mem::replace(&mut *self.acct.0.lock(), new);
        drop(old);
    }
}

// Linux comp_t has a 13-bit mantissa and a base-eight exponent.
fn compact(mut n: u64) -> u16 {
    let mut shift = 0;
    let mut round = false;
    while n > 0x1fff {
        round = n & 4 != 0;
        n >>= 3;
        shift += 1;
    }
    if round {
        n += 1;
        if n > 0x1fff {
            n >>= 3;
            shift += 1;
        }
    }
    if shift > 7 {
        u16::MAX
    } else {
        (shift << 13) | n as u16
    }
}

// Elapsed AHZ ticks are stored in binary32 even on soft-float targets.
// Use the integer encoding so the exit path never borrows userspace FP state.
fn elapsed_ticks(ticks: u64) -> u32 {
    if ticks == 0 {
        return 0;
    }
    let exponent = 63 - ticks.leading_zeros();
    let significand = if exponent <= 23 {
        ticks << (23 - exponent)
    } else {
        let shift = exponent - 23;
        let mantissa = ticks >> shift;
        let rest = ticks & ((1 << shift) - 1);
        let half = 1 << (shift - 1);
        mantissa + u64::from(rest > half || (rest == half && mantissa & 1 != 0))
    };
    ((exponent + 126) << 23) + significand as u32
}

pub(super) fn on_exit(current: &UserTaskRef, code: i32, cpu: ProcessCpuTime) {
    let thread = current.as_thread();
    let process = &thread.proc_data;
    let mut ns = Some(thread.active_pid_namespace());
    while let Some(observer) = ns {
        ns = observer.parent();
        let Some(file) = observer.acct.0.lock().clone() else {
            continue;
        };
        let Some(pid) = process.identity().visible_number(&observer) else {
            continue;
        };
        let ppid = process
            .proc
            .parent()
            .and_then(|p| p.identity().visible_number(&observer));
        let cred = thread.cred();
        let elapsed = ax_runtime::hal::time::monotonic_time_nanos()
            .saturating_sub(process.accounting.started_ns);
        let birth = ax_runtime::hal::time::wall_time()
            .saturating_sub(core::time::Duration::from_nanos(elapsed));
        let mut record = [0u8; 64];
        record[0] = if code & 0x7f != 0 { 16 } else { 0 } | if code & 0x80 != 0 { 8 } else { 0 };
        record[1] = 3 | if cfg!(target_endian = "big") { 0x80 } else { 0 };
        let values = [
            code as u32,
            cred.uid,
            cred.gid,
            pid.get(),
            ppid.map_or(0, |id| id.get()),
            birth.as_secs() as u32,
            elapsed_ticks(elapsed / 10_000_000),
        ];
        for (word, value) in record[4..32].chunks_exact_mut(4).zip(values) {
            word.copy_from_slice(&value.to_ne_bytes());
        }
        let ticks = |d: core::time::Duration| compact((d.as_millis() / 10) as u64);
        record[32..34].copy_from_slice(&ticks(cpu.user()).to_ne_bytes());
        record[34..36].copy_from_slice(&ticks(cpu.system()).to_ne_bytes());
        record[42..44].copy_from_slice(&compact(process.page_fault_count()).to_ne_bytes());
        let name = current.name();
        let len = name.len().min(15);
        record[48..48 + len].copy_from_slice(&name.as_bytes()[..len]);
        // Accounting is best effort. A full filesystem must not prevent exit.
        let _ = file.write(&record[..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounting_encodings_cover_rounding_and_saturation() {
        for n in [0, 1, 100, (1 << 24) + 1, (1 << 24) + 3, u64::MAX] {
            assert_eq!(elapsed_ticks(n), (n as f32).to_bits());
        }
        assert_eq!(compact(8191), 8191);
        assert_eq!(compact(8192), 0x2400);
        assert_eq!(compact(u64::MAX), u16::MAX);
    }
}
