//! Bounded ELF64 crash snapshot. Keep the faulting thread's registers and
//! signal even if the stack pointer is invalid or the size limit is small.
use alloc::{format, vec, vec::Vec};

use ax_fs_ng::vfs::OpenOptions;
use ax_runtime::hal::cpu::user::UserContext;
use linux_raw_sys::general::{AT_FDCWD, RLIMIT_CORE, RLIMIT_FSIZE};
use starry_signal::SignalInfo;

use crate::{
    StarryError, StarryResult, file::with_fs, mm::vm_load, syscall::mutation_credentials,
    task::UserTaskRef,
};

const PAGE: usize = 4096;
const EHDR: usize = 64;
const PHDR: usize = 56;
const MACHINE: u16 = if cfg!(target_arch = "riscv64") {
    243
} else if cfg!(target_arch = "loongarch64") {
    258
} else if cfg!(target_arch = "aarch64") {
    183
} else {
    62
};

fn note(out: &mut Vec<u8>, kind: u32, desc: &[u8]) {
    out.extend_from_slice(&5u32.to_le_bytes());
    out.extend_from_slice(&(desc.len() as u32).to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(b"CORE\0\0\0\0");
    out.extend_from_slice(desc);
    out.resize(out.len().next_multiple_of(4), 0);
}

fn snapshot(current: &UserTaskRef, uctx: &UserContext, sig: &SignalInfo, limit: u64) -> Vec<u8> {
    let sp = uctx.sp() & !(PAGE - 1);
    let stack = if limit >= (2 * PAGE) as u64 {
        vm_load(current, sp as *const u8, PAGE).ok()
    } else {
        None
    };
    let count = 1 + usize::from(stack.is_some());
    let notes = EHDR + count * PHDR;
    let mut out = vec![0u8; notes];
    out[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    out[16..18].copy_from_slice(&4u16.to_le_bytes()); // ET_CORE
    out[18..20].copy_from_slice(&MACHINE.to_le_bytes());
    out[20..24].copy_from_slice(&1u32.to_le_bytes());
    out[32..40].copy_from_slice(&(EHDR as u64).to_le_bytes());
    out[52..54].copy_from_slice(&(EHDR as u16).to_le_bytes());
    out[54..56].copy_from_slice(&(PHDR as u16).to_le_bytes());
    out[56..58].copy_from_slice(&(count as u16).to_le_bytes());

    // ELF64 elf_prstatus: siginfo, cursig, masks, ids, four timevals,
    // general registers and the fpvalid word (no FP note in this snapshot).
    let regs = super::ptrace::core_registers(uctx);
    let mut status = vec![0u8; 112 + regs.len() + 8];
    status[..4].copy_from_slice(&(sig.signo() as i32).to_le_bytes());
    status[4..8].copy_from_slice(&sig.code().to_le_bytes());
    status[12..14].copy_from_slice(&(sig.signo() as u16).to_le_bytes());
    let ids = [
        current.as_thread().user_tid().get(),
        super::sys_getppid(current).unwrap_or(0) as u32,
        super::sys_getpgid(current, 0).unwrap_or(0) as u32,
        super::sys_getsid(current, 0).unwrap_or(0) as u32,
    ];
    for (slot, id) in status[32..48].chunks_exact_mut(4).zip(ids) {
        slot.copy_from_slice(&id.to_le_bytes());
    }
    status[112..112 + regs.len()].copy_from_slice(&regs);
    note(&mut out, 1, &status);
    note(&mut out, 0x53494749, bytemuck::bytes_of(sig)); // NT_SIGINFO
    let note_len = out.len() - notes;
    let ph = &mut out[EHDR..notes];
    ph[0..4].copy_from_slice(&4u32.to_le_bytes()); // PT_NOTE
    ph[8..16].copy_from_slice(&(notes as u64).to_le_bytes());
    ph[32..40].copy_from_slice(&(note_len as u64).to_le_bytes());
    ph[48..56].copy_from_slice(&4u64.to_le_bytes());

    if let Some(stack) = stack {
        let ph = &mut ph[PHDR..];
        ph[..4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
        ph[4..8].copy_from_slice(&6u32.to_le_bytes()); // PF_R | PF_W
        ph[16..24].copy_from_slice(&(sp as u64).to_le_bytes());
        for off in [8, 32, 40, 48] {
            ph[off..off + 8].copy_from_slice(&(PAGE as u64).to_le_bytes());
        }
        out.resize(PAGE, 0);
        out.extend_from_slice(&stack);
    }
    out
}

pub(crate) fn write_core_dump(
    current: &UserTaskRef,
    uctx: &UserContext,
    sig: &SignalInfo,
) -> StarryResult<()> {
    let thread = current.as_thread();
    let process = &thread.proc_data;
    let limit = process
        .rlimit_current(RLIMIT_CORE)
        .min(process.rlimit_current(RLIMIT_FSIZE));
    if process.dumpable() != 1 || limit < PAGE as u64 {
        return Err(StarryError::PermissionDenied);
    }
    let cred = thread.cred();
    let name = format!("core.{}", process.identity().active_number().get());
    let data = snapshot(current, uctx, sig, limit);
    // Never follow or truncate a pre-existing name in an untrusted CWD.
    let file = with_fs(AT_FDCWD, |fs| {
        Ok(OpenOptions::new()
            .create_new(true)
            .create(true)
            .write(true)
            .no_follow(true)
            .user(cred.fsuid, cred.fsgid)
            .mode(0o600)
            .open_with_credentials(fs, name.as_str(), &mutation_credentials(&cred))?
            .into_file()?)
    })?;
    let mut offset = 0;
    while offset < data.len() {
        let n = file.write_at(&data[offset..], offset as u64)?;
        if n == 0 {
            return Err(StarryError::from(crate::Errno::EIO));
        }
        offset += n;
    }
    file.sync(false)?;
    Ok(())
}
