//! One bounded capture window within an otherwise uninterrupted child workload.
use std::{
    ffi::OsString,
    process::Command,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use aya::{Ebpf, programs::TracePoint};

use crate::observe::{Collector, now_ns};

#[derive(Clone, Copy)]
pub struct Window {
    pub delay: Duration,
    pub duration: Duration,
}

pub fn run(
    bpf: &mut Ebpf,
    collector: &Collector,
    command: &[OsString],
    window: Window,
) -> anyhow::Result<()> {
    let origin = Instant::now();
    println!(
        "VENUOS_WINDOW_PLAN origin_ns={} start_seconds={} duration_seconds={} culled_boundary_intervals=true",
        now_ns()?,
        window.delay.as_secs(),
        window.duration.as_secs()
    );
    let mut child = Command::new(&command[0])
        .args(&command[1..])
        .spawn()
        .context("start workload")?;
    // A controller failure must still reap its direct child. The diagnostic
    // process exits afterward, which releases BPF links and the native stream.
    let result = (|| {
        loop {
            if let Some(status) = child.try_wait()? {
                anyhow::bail!("workload ended before observation window: {status}");
            }
            if origin.elapsed() >= window.delay {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let begin = collector.begin_window()?;
        let entry: &mut TracePoint = bpf
            .program_mut("syscall_entry")
            .context("entry missing")?
            .try_into()?;
        entry.attach("raw_syscalls", "sys_enter")?;
        println!("VENUOS_WINDOW_BEGIN timestamp_ns={begin}");
        let deadline = Instant::now() + window.duration;
        let mut early_exit = None;
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                early_exit = Some(status);
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let entry: &mut TracePoint = bpf
            .program_mut("syscall_entry")
            .context("entry missing")?
            .try_into()?;
        entry.unload()?;
        let end = now_ns()?;
        collector.end_window(end)?;
        println!("VENUOS_WINDOW_END timestamp_ns={end}");
        let status = match early_exit {
            Some(status) => status,
            None => child.wait()?,
        };
        ensure!(status.success(), "workload failed: {status}");
        ensure!(
            early_exit.is_none(),
            "workload ended before requested window duration"
        );
        Ok(())
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}
