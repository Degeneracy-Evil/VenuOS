use std::{collections::BTreeSet, ffi::OsString, fs, process::Command, thread};

use anyhow::{Context, bail, ensure};
use aya::{
    Ebpf,
    maps::{Array, MapData, PerCpuArray},
    programs::{KProbe, TracePoint},
};
use venuos_profile_common::{
    Counters, EXCLUDED_TID, GATE, LATENCY, SAMPLE_MASK, SELF_TEST, SYSCALLS,
};

struct Options {
    latency: bool,
    sample_every: u64,
    command: Vec<OsString>,
}

fn options() -> anyhow::Result<Options> {
    let mut args = std::env::args_os().skip(1);
    let mut result = Options {
        latency: false,
        sample_every: 1024,
        command: Vec::new(),
    };
    while let Some(arg) = args.next() {
        if arg == "--" {
            result.command.extend(args);
            break;
        }
        if arg == "--latency" {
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
            bail!("usage: venuos-profile [--latency] [--sample-every N] [-- command args...]");
        }
    }
    Ok(result)
}

fn return_symbol() -> anyhow::Result<String> {
    let symbols: BTreeSet<_> = fs::read_to_string("/proc/kallsyms")?
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let _address = fields.next()?;
            let kind = fields.next()?;
            let name = fields.next()?;
            matches!(kind, "t" | "T").then_some(name)
        })
        .filter(|name| name.contains("handle_syscall"))
        .map(str::to_owned)
        .collect();
    ensure!(
        symbols.len() == 1,
        "expected one handle_syscall symbol, found {symbols:?}"
    );
    symbols.into_iter().next().context("missing handle_syscall")
}

fn self_test() -> anyhow::Result<u64> {
    let cpus = aya::util::online_cpus().map_err(|(_, error)| error)?;
    ensure!(!cpus.is_empty(), "no online CPUs");
    let mut workers = Vec::new();
    for worker in 0..8 {
        let cpu = cpus[worker % cpus.len()] as usize;
        workers.push(thread::spawn(move || -> anyhow::Result<()> {
            // SAFETY: the zeroed cpu_set_t is initialized before passing its
            // exact size to Linux. Each worker changes only its own affinity.
            unsafe {
                let mut set: libc::cpu_set_t = std::mem::zeroed();
                libc::CPU_ZERO(&mut set);
                ensure!(cpu < libc::CPU_SETSIZE as usize, "CPU exceeds cpu_set_t");
                libc::CPU_SET(cpu, &mut set);
                if libc::sched_setaffinity(0, std::mem::size_of_val(&set), &set) != 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
                let identity = ((libc::syscall(libc::SYS_getpid) as u64) << 32)
                    | libc::syscall(libc::SYS_gettid) as u64;
                for _ in 0..1000 {
                    ensure!(
                        libc::syscall(libc::SYS_getpgid, 0, identity) >= 0,
                        "getpgid failed"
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
    Ok(8000)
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
    if options.latency {
        let symbol = return_symbol()?;
        let program: &mut KProbe = bpf
            .program_mut("syscall_return")
            .context("return program missing")?
            .try_into()?;
        program.load()?;
        program.attach(&symbol, 0)?;
        println!("VENUOS_PROFILE_RETURN_SYMBOL {symbol}");
    }
    let program: &mut TracePoint = bpf
        .program_mut("syscall_entry")
        .context("entry program missing")?
        .try_into()?;
    program.load()?;
    program.attach("raw_syscalls", "sys_enter")?;
    config.set(GATE, 1, 0)?;
    println!(
        "VENUOS_PROFILE_BEGIN latency={} sample_every={}",
        options.latency, options.sample_every
    );
    let workload = if options.command.is_empty() {
        self_test().map(Some)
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
    config.set(GATE, 0, 0)?;
    let program: &mut TracePoint = bpf
        .program_mut("syscall_entry")
        .context("entry program missing")?
        .try_into()?;
    program.unload()?;
    if options.latency {
        let program: &mut KProbe = bpf
            .program_mut("syscall_return")
            .context("return program missing")?
            .try_into()?;
        program.unload()?;
    }
    let expected = workload?;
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
    ensure!(
        lost_count == 0,
        "probe recorded {lost_count} map or task-identity errors"
    );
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
                controlled[1] == expected && controlled[2] > 0,
                "incomplete latency pairs: {controlled:?}"
            );
        }
    }
    println!(
        "VENUOS_PROFILE_PASS syscalls={} lost={lost_count} self_test_entries={}",
        rows.len(),
        controlled[0]
    );
    Ok(())
}
