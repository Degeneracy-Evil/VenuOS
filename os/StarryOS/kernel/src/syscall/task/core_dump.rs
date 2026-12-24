//! Bounded ELF64 crash snapshot. Keep the faulting thread's registers and
//! signal even if the stack pointer is invalid or the size limit is small.
use alloc::{string::String, vec, vec::Vec};
use core::fmt::Write;

use ax_fs_ng::vfs::OpenOptions;
use ax_memory_addr::VirtAddr;
use ax_runtime::hal::{cpu::user::UserContext, paging::MappingFlags};
use linux_raw_sys::general::{AT_FDCWD, RLIMIT_CORE, RLIMIT_FSIZE};
use starry_signal::SignalInfo;

use crate::{
    StarryError, StarryResult,
    file::with_fs,
    mm::{MmPin, VmaId},
    syscall::mutation_credentials,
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

// Keep pipes and external helpers out of the crash path.
static CORE_PATTERN: crate::sync::Mutex<String> = crate::sync::Mutex::new(String::new());

pub(crate) fn core_pattern() -> String {
    let name = CORE_PATTERN.lock();
    if name.is_empty() {
        String::from("core.%p")
    } else {
        name.clone()
    }
}

pub(crate) fn set_core_pattern(pattern: &str) -> bool {
    if pattern.is_empty()
        || pattern.len() >= 128
        || pattern.starts_with('|')
        || pattern.contains(['\0', '\n'])
    {
        return false;
    }
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        if ch == '%' && !matches!(chars.next(), Some('%' | 'p' | 'u' | 'g' | 's' | 't')) {
            return false;
        }
    }
    *CORE_PATTERN.lock() = String::from(pattern);
    true
}

fn core_name(current: &UserTaskRef, sig: &SignalInfo) -> String {
    let thread = current.as_thread();
    let cred = thread.cred();
    let mut name = String::new();
    let pattern = core_pattern();
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            name.push(ch);
            continue;
        }
        match chars.next() {
            Some('p') => write!(
                name,
                "{}",
                thread.proc_data.identity().active_number().get()
            )
            .unwrap(),
            Some('u') => write!(name, "{}", cred.uid).unwrap(),
            Some('g') => write!(name, "{}", cred.gid).unwrap(),
            Some('s') => write!(name, "{}", sig.signo() as i32).unwrap(),
            Some('t') => write!(name, "{}", ax_runtime::hal::time::wall_time().as_secs()).unwrap(),
            _ => name.push('%'),
        }
    }
    name
}

struct Load {
    start: VirtAddr,
    len: usize,
    flags: u32,
    id: VmaId,
}

fn dump_ranges(pin: &MmPin, limit: usize, stack: usize) -> StarryResult<Vec<Load>> {
    // Bound metadata and disk use even for an unlimited RLIMIT_CORE. Reserve
    // space for the ELF and note headers, then prioritize the stack page.
    const MAX_LOADS: usize = 256;
    let mut ranges: Vec<Load> = Vec::new();
    ranges
        .try_reserve_exact(MAX_LOADS)
        .map_err(|_| StarryError::NoMemory)?;
    let mut payload = 0;
    let mm = pin.lock();
    for stack_pass in [true, false] {
        mm.for_each_dump_page(|va, rights, id| {
            if (va.as_usize() == stack) != stack_pass {
                return true;
            }
            let next = ranges.len() + 1;
            let header = (EHDR + (next + 1) * PHDR + 1024).next_multiple_of(PAGE);
            if next > MAX_LOADS || header + payload + PAGE > limit {
                return false;
            }
            let flags = 4 * u32::from(rights.contains(MappingFlags::READ))
                | 2 * u32::from(rights.contains(MappingFlags::WRITE))
                | u32::from(rights.contains(MappingFlags::EXECUTE));
            if let Some(last) = ranges.last_mut()
                && last.id == id
                && last.start + last.len == va
            {
                last.len += PAGE;
            } else {
                ranges.push(Load {
                    start: va,
                    len: PAGE,
                    flags,
                    id,
                });
            }
            payload += PAGE;
            !stack_pass
        });
    }
    Ok(ranges)
}

fn snapshot(
    current: &UserTaskRef,
    uctx: &UserContext,
    sig: &SignalInfo,
    loads: &[Load],
) -> Vec<u8> {
    let count = 1 + loads.len();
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

    let data_start = (notes + note_len).next_multiple_of(PAGE);
    let mut offset = data_start;
    for (load, header) in loads.iter().zip(ph[PHDR..].chunks_exact_mut(PHDR)) {
        header[..4].copy_from_slice(&1u32.to_le_bytes());
        header[4..8].copy_from_slice(&load.flags.to_le_bytes());
        for (i, value) in [
            (8, offset),
            (16, load.start.as_usize()),
            (32, load.len),
            (40, load.len),
            (48, PAGE),
        ] {
            header[i..i + 8].copy_from_slice(&(value as u64).to_le_bytes());
        }
        offset += load.len;
    }
    if !loads.is_empty() {
        out.resize(data_start, 0);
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
    let name = core_name(current, sig);
    let pin = process.pin_aspace()?;
    let limit = limit.min(16 * 1024 * 1024) as usize;
    let loads = dump_ranges(&pin, limit, uctx.sp() & !(PAGE - 1))?;
    let data = snapshot(current, uctx, sig, &loads);
    if data.len() > limit {
        return Err(StarryError::NoMemory);
    }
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
    let mut offset = 0u64;
    let mut append = |mut buf: &[u8]| -> StarryResult {
        while !buf.is_empty() {
            let n = file.write_at(buf, offset)?;
            if n == 0 {
                return Err(StarryError::from(crate::Errno::EIO));
            }
            offset += n as u64;
            buf = &buf[n..];
        }
        Ok(())
    };
    append(&data)?;
    let mut page = vec![0; PAGE];
    for load in loads {
        for i in (0..load.len).step_by(PAGE) {
            // No VM lock over filesystem I/O. A concurrent unmap or VMA
            // replacement contributes zeros, never bytes from a new mapping.
            if !pin
                .lock()
                .read_dump_page(load.start + i, load.id, &mut page)
            {
                page.fill(0);
            }
            append(&page)?;
        }
    }
    file.sync(false)?;
    Ok(())
}
