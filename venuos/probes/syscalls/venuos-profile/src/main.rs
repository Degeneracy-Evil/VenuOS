mod observe;
mod window;

use std::{
    ffi::OsString,
    process::Command,
    sync::{Arc, Barrier},
    thread,
};

use anyhow::{Context, bail, ensure};
use aya::{
    Ebpf,
    maps::{Array, HashMap, MapData, PerCpuArray},
    programs::TracePoint,
};
use venuos_profile_common::{
    Counters, EXCLUDED_TID, EXPECTED_GETPGID, GATE, LATENCY, Pending, SAMPLE_MASK, SELF_TEST,
    SYSCALLS,
};

const WORKERS: usize = 32;

struct Options {
    latency: bool,
    sample_every: u64,
    command: Vec<OsString>,
    observe: bool,
    tree: bool,
    phase: String,
    window: Option<window::Window>,
}

fn options() -> anyhow::Result<Options> {
    let mut args = std::env::args_os().skip(1);
    let mut delay = None;
    let mut duration = None;
    let mut result = Options {
        latency: false,
        sample_every: 1024,
        command: Vec::new(),
        observe: false,
        tree: false,
        phase: "command".into(),
        window: None,
    };
    while let Some(arg) = args.next() {
        if arg == "--" {
            result.command.extend(args);
            break;
        }
        if arg == "--window-start" || arg == "--window-seconds" {
            let value: u64 = args
                .next()
                .context("missing window seconds")?
                .to_str()
                .context("invalid window seconds")?
                .parse()?;
            ensure!(value <= 14400, "window seconds exceed workload limit");
            if arg == "--window-start" {
                delay = Some(value);
            } else {
                duration = Some(value);
            }
        } else if arg == "--observe" {
            result.observe = true;
            result.latency = true;
        } else if arg == "--tree" {
            result.tree = true;
        } else if arg == "--phase" {
            result.phase = args
                .next()
                .context("missing phase")?
                .into_string()
                .map_err(|_| anyhow::anyhow!("invalid phase"))?;
            ensure!(
                !result.phase.is_empty()
                    && result.phase.len() <= 64
                    && result
                        .phase
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)),
                "invalid phase label"
            );
        } else if arg == "--latency" {
            result.latency = true;
        } else if arg == "--sample-every" {
            result.sample_every = args
                .next()
                .context("missing sample interval")?
                .to_str()
                .context("invalid sample interval")?
                .parse()?;
            ensure!(
                result.sample_every.is_power_of_two(),
                "sample interval must be a nonzero power of two"
            );
        } else {
            bail!(
                "usage: venuos-profile [--observe] [--tree] [--phase NAME] [--window-start SECONDS --window-seconds SECONDS] [--latency] [--sample-every N] [-- command args...]"
            );
        }
    }
    if delay.is_some() || duration.is_some() {
        let seconds = duration.context("window requires --window-seconds")?;
        ensure!(
            seconds > 0 && result.observe && !result.command.is_empty(),
            "window requires --observe, a command and positive duration"
        );
        result.window = Some(window::Window {
            delay: std::time::Duration::from_secs(delay.unwrap_or(0)),
            duration: std::time::Duration::from_secs(seconds),
        });
    }
    result.tree |= result.observe;
    Ok(result)
}

fn self_test(observe: bool) -> anyhow::Result<u64> {
    let health_snapshot = if observe {
        observe::check_stream_exclusive()?;
        Some(observe::HealthSnapshot::capture()?)
    } else {
        None
    };
    let cpus = aya::util::online_cpus().map_err(|(_, error)| error)?;
    ensure!(!cpus.is_empty(), "no online CPUs");
    ensure!(
        cpus.iter()
            .all(|cpu| (*cpu as usize) < libc::CPU_SETSIZE as usize),
        "CPU exceeds cpu_set_t"
    );
    let gate = Arc::new(Barrier::new(WORKERS));
    let mut workers = Vec::new();
    for worker in 0..WORKERS {
        let gate = gate.clone();
        let cpu = cpus[worker % cpus.len()] as usize;
        workers.push(thread::spawn(move || -> anyhow::Result<()> {
            // SAFETY: cpu_set_t contains only integer bit masks.
            let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
            // SAFETY: the CPU index is in bounds and set is initialized. The
            // syscall borrows its exact size and changes only this worker.
            let affinity = unsafe {
                libc::CPU_ZERO(&mut set);
                libc::CPU_SET(cpu, &mut set);
                libc::sched_setaffinity(0, std::mem::size_of_val(&set), &set)
            };
            let affinity_error = (affinity != 0).then(std::io::Error::last_os_error);
            // All workers reach the barrier even when affinity setup fails.
            gate.wait();
            if let Some(error) = affinity_error {
                return Err(error.into());
            }
            // SAFETY: the identity syscalls have no pointer arguments.
            let identity = unsafe {
                ((libc::syscall(libc::SYS_getpid) as u64) << 32)
                    | libc::syscall(libc::SYS_gettid) as u64
            };
            if observe {
                let until = std::time::Instant::now() + std::time::Duration::from_millis(250);
                let mut value = 1u64;
                while std::time::Instant::now() < until {
                    for _ in 0..65536 {
                        value = std::hint::black_box(value.wrapping_mul(33).wrapping_add(1));
                    }
                }
            }
            for index in 0..1000 {
                let pid = if index & 1 == 0 { 0_i64 } else { -1_i64 };
                // SAFETY: getpgid consumes integer arguments only. The extra
                // identity argument is ignored by the syscall implementation.
                let result = unsafe { libc::syscall(libc::SYS_getpgid, pid, identity) };
                if pid == 0 {
                    ensure!(result >= 0, "getpgid failed");
                } else {
                    ensure!(
                        result == -1
                            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH),
                        "invalid getpgid did not return ESRCH"
                    );
                }
            }
            Ok(())
        }));
    }
    for worker in workers {
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("worker panicked"))??;
    }
    if let Some(snapshot) = health_snapshot {
        snapshot.verify()?;
    }
    Ok((WORKERS * 1000) as u64)
}

fn main() -> anyhow::Result<()> {
    let options = options()?;
    let mut bpf = Ebpf::load(aya::include_bytes_aligned!(concat!(
        env!("OUT_DIR"),
        "/venuos-profile"
    )))?;
    let mut config: Array<MapData, u64> =
        Array::try_from(bpf.take_map("CONFIG").context("CONFIG missing")?)?;
    // SAFETY: gettid has no pointer arguments.
    let tid = unsafe { libc::syscall(libc::SYS_gettid) } as u64;
    config.set(EXCLUDED_TID, tid, 0)?;
    config.set(SAMPLE_MASK, options.sample_every - 1, 0)?;
    config.set(LATENCY, u64::from(options.latency), 0)?;
    config.set(SELF_TEST, u64::from(options.command.is_empty()), 0)?;
    config.set(
        venuos_profile_common::OBSERVE,
        u64::from(options.observe),
        0,
    )?;
    config.set(venuos_profile_common::TREE, u64::from(options.tree), 0)?;
    // SAFETY: getpgid has no pointer arguments; the loader is excluded.
    let group = unsafe { libc::syscall(libc::SYS_getpgid, 0) };
    ensure!(group >= 0, "getpgid failed in loader");
    config.set(EXPECTED_GETPGID, group as u64, 0)?;
    let collector = if options.observe {
        let collector = observe::Collector::start(&mut bpf, options.window.is_some())?;
        config.set(venuos_profile_common::COLLECTOR_TID, collector.tid, 0)?;
        Some(collector)
    } else {
        None
    };
    if options.tree || options.observe {
        observe::require_schema()?;
    }
    if options.tree || options.observe {
        let program: &mut TracePoint = bpf
            .program_mut("profile_fork")
            .context("fork program missing")?
            .try_into()?;
        program.load()?;
        program.attach("sched", "sched_process_fork")?;
    }
    if options.observe {
        let program: &mut TracePoint = bpf
            .program_mut("profile_exec")
            .context("exec program missing")?
            .try_into()?;
        program.load()?;
        program.attach("venuos", "process_exec")?;
    }
    if options.latency {
        let program: &mut TracePoint = bpf
            .program_mut("syscall_terminated")
            .context("termination program missing")?
            .try_into()?;
        program.load()?;
        program.attach("sched", "sched_process_exit")?;
        let program: &mut TracePoint = bpf
            .program_mut("syscall_return")
            .context("return program missing")?
            .try_into()?;
        program.load()?;
        program.attach("raw_syscalls", "sys_exit")?;
        println!("VENUOS_PROFILE_RETURN_TRACEPOINT raw_syscalls:sys_exit");
    }
    let program: &mut TracePoint = bpf
        .program_mut("syscall_entry")
        .context("entry program missing")?
        .try_into()?;
    program.load()?;
    if options.window.is_none() {
        program.attach("raw_syscalls", "sys_enter")?;
    }
    let window_start = observe::now_ns()?;
    config.set(GATE, 1, 0)?;
    println!(
        "VENUOS_PROFILE_BEGIN latency={} sample_every={}",
        options.latency, options.sample_every
    );
    let workload = if let Some(window) = options.window {
        window::run(
            &mut bpf,
            collector.as_ref().context("window collector missing")?,
            &options.command,
            window,
        )
        .map(|()| None)
    } else if options.command.is_empty() {
        self_test(options.observe).map(Some)
    } else {
        Command::new(&options.command[0])
            .args(&options.command[1..])
            .status()
            .context("start workload")
            .and_then(|status| {
                ensure!(status.success(), "workload failed: {status}");
                Ok(None)
            })
    };
    let window_end = observe::now_ns()?;
    let drained = if options.window.is_none() {
        collector
            .as_ref()
            .map_or(Ok(()), |collector| collector.drain_deferred())
    } else {
        Ok(())
    };
    config.set(GATE, 0, 0)?;
    if options.tree || options.observe {
        let program: &mut TracePoint = bpf
            .program_mut("profile_fork")
            .context("fork program missing")?
            .try_into()?;
        program.unload()?;
    }
    if options.observe {
        let program: &mut TracePoint = bpf
            .program_mut("profile_exec")
            .context("exec program missing")?
            .try_into()?;
        program.unload()?;
    }

    if options.window.is_none() {
        let program: &mut TracePoint = bpf
            .program_mut("syscall_entry")
            .context("entry program missing")?
            .try_into()?;
        program.unload()?;
    }
    if options.latency {
        let program: &mut TracePoint = bpf
            .program_mut("syscall_return")
            .context("return program missing")?
            .try_into()?;
        program.unload()?;
        let program: &mut TracePoint = bpf
            .program_mut("syscall_terminated")
            .context("termination program missing")?
            .try_into()?;
        program.unload()?;
    }
    if let Some(collector) = collector {
        collector.finish(&options.phase, window_start, window_end)?;
    }
    drained?;
    let expected = workload?;
    if options.latency {
        let pending: HashMap<_, u64, Pending> =
            HashMap::try_from(bpf.map("PENDING").context("PENDING missing")?)?;
        let unmatched = pending.iter().collect::<Result<Vec<_>, _>>()?.len();
        ensure!(
            unmatched == 0,
            "{unmatched} sampled syscalls have no exit event"
        );
    }
    let counters: PerCpuArray<_, Counters> =
        PerCpuArray::try_from(bpf.map("COUNTERS").context("COUNTERS missing")?)?;
    let mut rows = Vec::new();
    let mut controlled = [0u64; 4];
    for sysno in 0..SYSCALLS {
        let mut total = [0u64; 4];
        for values in counters.get(&sysno, 0)?.iter() {
            for index in 0..3 {
                total[index] += values[index];
            }
            total[3] = total[3].max(values[3]);
        }
        if sysno == libc::SYS_getpgid as u32 {
            controlled = total;
        }
        if total[0] != 0 {
            rows.push((sysno, total));
        }
    }
    rows.sort_by_key(|(_, row)| std::cmp::Reverse(row[0]));
    println!("syscall\tentries\tsampled_completions\ttotal_ns\tmax_ns");
    for (sysno, row) in &rows {
        println!("{sysno}\t{}\t{}\t{}\t{}", row[0], row[1], row[2], row[3]);
    }
    let lost: PerCpuArray<_, u64> =
        PerCpuArray::try_from(bpf.map("LOST").context("LOST missing")?)?;
    ensure!(!rows.is_empty(), "no syscall observations were collected");
    let mut lost_count = 0;
    for key in 0..2 {
        lost_count += lost.get(&key, 0)?.iter().sum::<u64>();
    }
    if lost_count != 0 {
        let failure: PerCpuArray<_, [u64; 3]> =
            PerCpuArray::try_from(bpf.map("FAILURE").context("FAILURE missing")?)?;
        eprintln!("VENUOS_PROFILE_FAILURE per_cpu={:x?}", failure.get(&0, 0)?);
    }
    ensure!(
        lost_count == 0,
        "probe recorded {lost_count} map or task-identity errors"
    );
    let terminated: PerCpuArray<_, u64> =
        PerCpuArray::try_from(bpf.map("TERMINATED").context("TERMINATED missing")?)?;
    let terminated_count: u64 = terminated.get(&0, 0)?.iter().sum();
    if let Some(expected) = expected {
        let padded: PerCpuArray<_, [u8; 3]> =
            PerCpuArray::try_from(bpf.map("PADDED").context("PADDED missing")?)?;
        let slots = padded.get(&0, 0)?;
        let cpus = aya::util::online_cpus().map_err(|(_, error)| error)?;
        for cpu in cpus.iter().take(8) {
            ensure!(
                slots[*cpu as usize] == [0xa5, 0x5a, *cpu as u8],
                "padded CPU slot mismatch on {cpu}"
            );
        }
        ensure!(
            controlled[0] == expected,
            "per-CPU count mismatch: {} != {expected}",
            controlled[0]
        );
        if options.latency && options.sample_every == 1 {
            ensure!(
                terminated_count == WORKERS as u64,
                "termination sample mismatch: {terminated_count}"
            );
            ensure!(
                controlled[1] == expected && controlled[2] > 0,
                "incomplete latency pairs: {controlled:?}"
            );
        }
    }
    println!(
        "VENUOS_PROFILE_PASS syscalls={} lost={lost_count} terminated_samples={terminated_count} self_test_entries={}",
        rows.len(),
        controlled[0]
    );
    Ok(())
}
