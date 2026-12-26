//! Guest-side supervisor for ordinary executables in the competition image.
//! Uses only the Linux syscall ABI shared by riscv64 and loongarch64.
#![no_std]
#![no_main]

use core::{arch::global_asm, ffi::CStr, mem::MaybeUninit, ptr};

#[cfg(target_arch = "riscv64")]
global_asm!(
    ".global _start",
    "_start: mv a0, sp",
    "tail start",
    ".global syscall5",
    "syscall5: mv a7, a5",
    "ecall",
    "ret",
);
#[cfg(target_arch = "loongarch64")]
global_asm!(
    ".global _start",
    "_start: move $a0, $sp",
    "b start",
    ".global syscall5",
    "syscall5: move $a7, $a5",
    "syscall 0",
    "jr $ra",
);

unsafe extern "C" {
    fn syscall5(a: usize, b: usize, c: usize, d: usize, e: usize, nr: usize) -> isize;
}

const EINTR: isize = -4;
const ENOEXEC: isize = -8;
const SIGCHLD: usize = 17;
const SIGTERM: usize = 15;
const SIGKILL: usize = 9;
const WNOHANG: usize = 1;
const SECOND: i64 = 1_000_000_000;
type Args = *const *const u8;

fn exit(status: usize) -> ! {
    // SAFETY: exit_group takes just a status, and cannot return.
    unsafe { syscall5(status, 0, 0, 0, 0, 94) };
    loop {
        core::hint::spin_loop()
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    exit(125)
}

fn close(fd: isize) {
    // SAFETY: only descriptors opened by the supervisor are passed here.
    unsafe { syscall5(fd as usize, 0, 0, 0, 0, 57) };
}

fn now() -> i64 {
    let mut ts = [0i64; 2];
    // SAFETY: clock_gettime(CLOCK_MONOTONIC) fills a native timespec.
    if unsafe { syscall5(1, ts.as_mut_ptr() as usize, 0, 0, 0, 113) } != 0 {
        return i64::MAX;
    }
    ts[0] * SECOND + ts[1]
}

fn fork() -> isize {
    // SAFETY: clone(SIGCHLD, NULL, ...) duplicates the entire address space,
    // including the stack, without sharing memory or the descriptor table.
    unsafe { syscall5(SIGCHLD, 0, 0, 0, 0, 220) }
}

fn wait(pid: usize, flags: usize) -> Option<usize> {
    let mut status = 0i32;
    loop {
        // SAFETY: positive child PID, writable wait status, no rusage.
        match unsafe { syscall5(pid, &mut status as *mut _ as usize, flags, 0, 0, 260) } {
            EINTR => continue,
            0 => return None,
            n if n < 0 => return Some(125),
            _ => {
                let sig = status as usize & 127;
                return Some(if sig == 0 {
                    (status as usize >> 8) & 255
                } else {
                    128 + sig
                });
            }
        }
    }
}

fn wait_until(pid: usize, fd: isize, deadline: i64) -> Option<usize> {
    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }
    let mut poll = PollFd {
        fd: fd as i32,
        events: 1,
        revents: 0,
    };
    let mut use_fd = fd >= 0;
    loop {
        if let Some(status) = wait(pid, WNOHANG) {
            return Some(status);
        }
        let left = deadline - now();
        if left <= 0 {
            return None;
        }
        if use_fd {
            let ts = [left / SECOND, left % SECOND];
            // SAFETY: ppoll receives one live pollfd and a relative timeout.
            let n = unsafe {
                syscall5(
                    &mut poll as *mut _ as usize,
                    1,
                    ts.as_ptr() as usize,
                    0,
                    0,
                    73,
                )
            };
            if n < 0 && n != EINTR || poll.revents & 0x20 != 0 {
                use_fd = false;
            }
        } else {
            // Descriptor pressure must not disable the deadlines.
            let ts = [0, left.min(20_000_000)];
            // SAFETY: nanosleep borrows the timespec only during the call.
            unsafe { syscall5(ts.as_ptr() as usize, 0, 0, 0, 0, 101) };
        }
    }
}

// Enumerate numeric names using the shared Linux dirent64 layout.
fn visit_pids(path: &CStr, prefix: &[u8], mut visit: impl FnMut(usize, &[u8])) {
    // SAFETY: openat(AT_FDCWD, path, O_DIRECTORY | O_NOFOLLOW).
    let fd = unsafe {
        syscall5(
            -100isize as usize,
            path.as_ptr() as usize,
            0x30000,
            0,
            0,
            56,
        )
    };
    if fd < 0 {
        return;
    }
    let mut buf = [0u8; 2048];
    'read: loop {
        // SAFETY: getdents64 writes at most buf.len() bytes.
        let n = unsafe { syscall5(fd as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 61) };
        if n == EINTR {
            continue;
        }
        if n <= 0 {
            break;
        }
        let mut rest = &buf[..n as usize];
        while rest.len() >= 20 {
            // linux_dirent64 has d_reclen at 16, d_type at 18, then d_name.
            let len = u16::from_ne_bytes([rest[16], rest[17]]) as usize;
            if !(20..=rest.len()).contains(&len) {
                break 'read;
            }
            let name = rest[19..len].split(|&b| b == 0).next().unwrap_or_default();
            rest = &rest[len..];
            let Some(digits) = name.strip_prefix(prefix) else {
                continue;
            };
            if !matches!(digits.first(), Some(b'1'..=b'9')) {
                continue;
            }
            let Some(pid) = core::str::from_utf8(digits)
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            visit(pid as usize, digits);
        }
    }
    close(fd);
}

fn in_session(pid: usize, sid: usize) -> bool {
    // SAFETY: getsid takes a numeric PID and no pointers.
    unsafe { syscall5(pid, 0, 0, 0, 0, 156) == sid as isize }
}

// Some LTP workers create test-<worker pid> and are reaped by the case
// itself on TERM. Capture just those names while getsid can still prove
// membership. Never infer ownership from PID ordering or a dead process.
fn cgroup_workers(sid: usize, owners: &mut [u8]) {
    let mut used = 0;
    visit_pids(c"/tmp/cgroup_unified/ltp", b"test-", |pid, digits| {
        // Leave room for the terminating NUL even on a full buffer.
        if pid != sid && used + digits.len() + 1 < owners.len() && in_session(pid, sid) {
            owners[used] = b' ';
            used += 1;
            owners[used..used + digits.len()].copy_from_slice(digits);
            used += digits.len();
        }
    });
}

// A timed-out stress case can leave hundreds of workers. Pin each PID
// before checking its session. The shell still checks for races and
// handles failures such as descriptor exhaustion.
fn kill_workers(sid: usize) {
    visit_pids(c"/proc", b"", |pid, _| {
        if pid == sid {
            return;
        }
        // SAFETY: pidfd_open on a process observed in procfs.
        let fd = unsafe { syscall5(pid, 0, 0, 0, 0, 434) };
        if fd >= 0 {
            if in_session(pid, sid) {
                // SAFETY: pidfd_send_signal with no siginfo or flags.
                unsafe { syscall5(fd as usize, SIGKILL, 0, 0, 0, 424) };
            }
            close(fd);
        }
    });
}

#[derive(Default)]
struct Timings {
    deadline: i64,
    term: i64,
    kill: i64,
}

impl Timings {
    // Emit one line only for unusually late cases. Milliseconds from before
    // fork: supervision start, first wait timeout, TERM, KILL, reap, cleanup
    // complete. Zero for a timeout or signal means it never happened.
    fn report(&self, begin: i64, start: i64, reaped: i64) {
        let end = now();
        if end.saturating_sub(begin) < 13 * SECOND && end.saturating_sub(reaped) < SECOND {
            return;
        }
        let mut line = [0u8; 160];
        let prefix = b"\n@ltp-late";
        line[..prefix.len()].copy_from_slice(prefix);
        let mut len = prefix.len();
        for t in [start, self.deadline, self.term, self.kill, reaped, end] {
            let ms = t.saturating_sub(begin).max(0) / 1_000_000;
            let mut digits = [0u8; 21];
            let number = decimal(&mut digits, ms as usize);
            let number = &number[..number.len() - 1];
            line[len] = b' ';
            len += 1;
            line[len..len + number.len()].copy_from_slice(number);
            len += number.len();
        }
        line[len] = b'\n';
        // SAFETY: write borrows the initialized line on the stack.
        unsafe { syscall5(2, line.as_ptr() as usize, len + 1, 0, 0, 64) };
    }
}

fn supervise(
    pid: usize,
    start: i64,
    sid: usize,
    owners: &mut [u8],
    timings: &mut Timings,
) -> (usize, bool) {
    // SAFETY: pidfd_open on our unreaped child, with no flags.
    let fd = unsafe { syscall5(pid, 0, 0, 0, 0, 434) };
    let mut expired = false;
    let mut status = None;
    for (seconds, sig) in [(8, SIGTERM), (12, SIGKILL)] {
        status = wait_until(pid, fd, start.saturating_add(seconds * SECOND));
        if status.is_some() {
            break;
        }
        if !expired {
            timings.deadline = now();
            cgroup_workers(sid, owners);
            // Interrupting an active hierarchy mid-test can make LTP
            // recursively retry cleanup until KILL. Give the case most
            // of its existing grace period to finish, keeping the same
            // absolute hard deadline and one second for TERM.
            if owners[0] != 0 {
                status = wait_until(pid, fd, start.saturating_add(11 * SECOND));
                if status.is_some() {
                    break;
                }
            }
        }
        if sig == SIGTERM {
            timings.term = now();
        } else {
            timings.kill = now();
        }
        expired = true;
        // SAFETY: wait_until has not reaped this PID, so it cannot be reused.
        unsafe { syscall5(pid, sig, 0, 0, 0, 129) };
    }
    if fd >= 0 {
        close(fd);
    }
    (status.or_else(|| wait(pid, 0)).unwrap_or(125), expired)
}

// A case may fork a worker which writes its result just after the original
// process exits. Reap adopted descendants before printing the case boundary.
// Bound the grace period and never extend the original TERM deadline.
fn descendants_left(until: i64, wait_live: bool) -> bool {
    loop {
        // SAFETY: wait4(-1, NULL, WNOHANG, NULL) only consumes our children.
        let result = unsafe { syscall5(usize::MAX, 0, WNOHANG, 0, 0, 260) };
        if result < 0 && result != EINTR {
            return false;
        }
        let left = until - now();
        if left <= 0 {
            return true;
        }
        if result == 0 {
            if !wait_live {
                return true;
            }
            let pause = [0, left.min(2_000_000)];
            // SAFETY: nanosleep borrows the timespec until it returns.
            unsafe { syscall5(pause.as_ptr() as usize, 0, 0, 0, 0, 101) };
        }
    }
}

fn has_tmp_mount() -> bool {
    // SAFETY: openat(AT_FDCWD, path, O_RDONLY).
    let fd = unsafe {
        syscall5(
            -100isize as usize,
            c"/proc/mounts".as_ptr() as usize,
            0,
            0,
            0,
            56,
        )
    };
    if fd < 0 {
        return true;
    }
    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    let mut matched = 0;
    let found = 'read: loop {
        // SAFETY: read writes at most buf.len() bytes into this local buffer.
        let n = unsafe { syscall5(fd as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 63) };
        if n == EINTR {
            continue;
        }
        if n <= 0 {
            break n < 0;
        }
        // SAFETY: exactly this prefix was initialized by read.
        let bytes = unsafe { core::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), n as usize) };
        for &byte in bytes {
            if byte == b"/tmp/"[matched] {
                matched += 1;
                if matched == 5 {
                    break 'read true;
                }
            } else {
                matched = usize::from(byte == b'/');
            }
        }
    };
    close(fd);
    found
}

// Leave the final zero byte in place for callers passing a C string.
fn decimal(digits: &mut [u8; 21], mut n: usize) -> &[u8] {
    let mut pos = digits.len() - 1;
    loop {
        pos -= 1;
        digits[pos] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            return &digits[pos..];
        }
    }
}

fn cleanup(sid: usize, case_pid: usize, owners: &[u8], env: Args, status: usize) {
    let mut digits = [0u8; 21];
    let mut code = [0u8; 21];
    let mut child_pid = [0u8; 21];
    let bb = c"/bin/busybox";
    let args = [
        bb.as_ptr().cast(),
        c"sh".as_ptr().cast(),
        c"/tmp/ltp_cleanup.sh".as_ptr().cast(),
        decimal(&mut digits, sid).as_ptr(),
        decimal(&mut code, status).as_ptr(),
        decimal(&mut child_pid, case_pid).as_ptr(),
        owners.as_ptr(),
        ptr::null(),
    ];
    let child = fork();
    if child > 0 {
        wait(child as usize, 0);
        return;
    }
    // On fork failure (e.g. pids exhaustion), replace the supervisor.
    // Cleanup excludes the session leader and returns the original status.
    // SAFETY: the command and its arguments are live C strings.
    unsafe {
        if child == 0 {
            syscall5(0, 0, 0, 0, 0, 157);
        }
        syscall5(
            bb.as_ptr() as usize,
            args.as_ptr() as usize,
            env as usize,
            0,
            0,
            221,
        );
    }
    exit(status)
}

// A group-directed signal from a case must not terminate its watchdog.
// The case inherits exactly the original signal mask on exec.
fn block_group_signals() -> u64 {
    let mut old = 0u64;
    let mut mask = 0u64;
    for signal in [1, 2, 3, 10, 12, 13, 14, SIGTERM] {
        mask |= 1 << (signal - 1);
    }
    // SAFETY: rt_sigprocmask(SIG_BLOCK, ...) takes two native sigsets.
    if unsafe {
        syscall5(
            0,
            &mask as *const _ as usize,
            &mut old as *mut _ as usize,
            8,
            0,
            135,
        )
    } != 0
    {
        exit(125)
    }
    old
}

// SAFETY: _start passes the Linux ELF initial stack before using any frame.
#[unsafe(no_mangle)]
unsafe extern "C" fn start(sp: *const usize) -> ! {
    // SAFETY: argc, argv, NULL and envp follow the native process entry ABI.
    let argc = unsafe { *sp };
    if argc < 2 {
        exit(125)
    }
    let argv = unsafe { sp.add(2).cast::<*const u8>() };
    let env = unsafe { sp.add(argc + 2).cast::<*const u8>() };
    let program = unsafe { CStr::from_ptr((*argv).cast()) };
    // SAFETY: setsid has no arguments. The supervisor, not the case, leads.
    let sid = unsafe { syscall5(0, 0, 0, 0, 0, 157) };
    if sid < 0 {
        exit(125)
    }
    // SAFETY: prctl(PR_SET_CHILD_SUBREAPER, 1) applies to this supervisor
    // only. The flag is not inherited across fork. Older kernels can still
    // run cases without orphan tracking.
    let subreaper = unsafe { syscall5(36, 1, 0, 0, 0, 167) } == 0;
    let mask = block_group_signals();
    let begin = now();
    let pid = fork();
    if pid == 0 {
        // SAFETY: SIG_SETMASK restores the eight-byte mask saved above.
        if unsafe { syscall5(2, &mask as *const _ as usize, 0, 8, 0, 135) } != 0 {
            exit(125)
        }
        // SAFETY: forward the original executable path, argv and envp.
        let err = unsafe {
            syscall5(
                program.as_ptr() as usize,
                argv as usize,
                env as usize,
                0,
                0,
                221,
            )
        };
        // Like execvp, retry executable text without a shebang in /bin/sh.
        // The failed exec left argc, argv and envp on our private stack.
        if err == ENOEXEC {
            let sh = c"/bin/sh";
            // SAFETY: argv[-1] is the writable argv[0] of the supervisor.
            // Replacing just that slot prepends "sh" to the original command
            // while retaining every argument and the terminating NULL.
            unsafe {
                let args = argv.sub(1).cast_mut();
                args.write(sh.as_ptr().cast());
                syscall5(sh.as_ptr() as usize, args as usize, env as usize, 0, 0, 221);
            }
            exit(127);
        }
        exit(if err == -2 { 127 } else { 126 });
    }
    if pid < 0 {
        exit(125)
    }
    let start = now();
    let mut owners = [0u8; 256];
    let mut timings = Timings::default();
    let (rc, expired) = supervise(pid as usize, start, sid as usize, &mut owners, &mut timings);
    let reaped = now();
    let grace = || now().saturating_add(100_000_000);
    // Reap zombies before scanning /proc, even on timeout. Do not sleep
    // for live descendants when the case already needs to be killed.
    let abnormal = expired || rc >= 128;
    let mut until = reaped.saturating_add(100_000_000);
    if !abnormal {
        until = until.min(start.saturating_add(8 * SECOND));
    }
    let left = subreaper && descendants_left(until, !abnormal);
    if left && expired && owners[0] != 0 {
        kill_workers(sid as usize);
        let _ = descendants_left(grace(), true);
    }
    if abnormal || left || has_tmp_mount() {
        cleanup(sid as usize, pid as usize, &owners, env, rc);
        if subreaper {
            // Cleanup sends SIGKILL from another session. Reap the resulting
            // zombies here, before PID 1 has to adopt them a second time.
            let _ = descendants_left(grace(), true);
        }
    }
    timings.report(begin, start, reaped);
    exit(rc)
}
