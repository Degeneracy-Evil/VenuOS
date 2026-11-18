use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use aya::{
    Ebpf,
    maps::{PerfEventArray, perf::PerfEvent},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, write::GzEncoder};
use serde_json::{Value, json};
use venuos_profile_common::{EVENT_CPU, Event};

pub struct Collector {
    stop: Arc<AtomicBool>,
    worker: JoinHandle<anyhow::Result<Collected>>,
    pub tid: u64,
    initial_drops: u64,
    control: mpsc::Sender<CaptureCommand>,
}

enum CaptureCommand {
    Begin(mpsc::SyncSender<u64>),
    End(u64, mpsc::SyncSender<()>),
}

struct ClosingWindow {
    target: Vec<(u64, u64)>,
    started: Instant,
    reply: mpsc::SyncSender<()>,
}

struct Collected {
    path: PathBuf,
    count: u64,
    lost: u64,
    capacity_rejected: u64,
    boundary_syscalls: u64,
    window: Option<(u64, u64)>,
    source_drops: u64,
    kinds: BTreeMap<u64, u64>,
    mappings: Vec<Value>,
    native_seen: u64,
    native_excluded: u64,
    event_capacity_bytes: usize,
}

struct Sink {
    collected: Collected,
    records: Vec<Event>,
    targets: BTreeMap<u64, u64>,
    seen: BTreeSet<u32>,
    limit: u64,
}

impl Sink {
    fn new(path: PathBuf) -> Self {
        Self {
            records: Vec::new(),
            limit: 8_000_000,
            targets: BTreeMap::new(),
            seen: BTreeSet::new(),
            collected: Collected {
                path,
                count: 0,
                lost: 0,
                capacity_rejected: 0,
                boundary_syscalls: 0,
                window: None,
                source_drops: 0,
                kinds: BTreeMap::new(),
                mappings: Vec::new(),
                native_seen: 0,
                native_excluded: 0,
                event_capacity_bytes: 0,
            },
        }
    }

    fn record(&mut self, event: Event) -> anyhow::Result<()> {
        // Identity admission must survive a full storage buffer.
        if event.kind == 5 {
            self.targets.insert(event.subject, event.timestamp_ns);
        }
        if let Some((begin, end)) = self.collected.window {
            if event.kind == 1
                && (event.timestamp_ns < begin
                    || event.timestamp_ns.saturating_add(event.values[1]) > end)
            {
                self.collected.boundary_syscalls += 1;
                return Ok(());
            }
            if matches!(event.kind, 2..=4) && !(begin..=end).contains(&event.timestamp_ns) {
                return Ok(());
            }
        }
        if self.collected.count >= self.limit {
            self.collected.capacity_rejected += 1;
            return Ok(());
        }
        self.collected.count += 1;
        *self.collected.kinds.entry(event.kind).or_insert(0) += 1;
        self.records.push(event);
        if self.collected.count.is_multiple_of(65536) {
            println!(
                "VENUOS_OBSERVATION_PROGRESS events={} native_seen={} outside_tree={}",
                self.collected.count, self.collected.native_seen, self.collected.native_excluded
            );
        }
        let tgid = (event.identity >> 32) as u32;
        if tgid != 0
            && (event.kind == EVENT_CPU || event.kind == 6)
            && (!self.seen.contains(&tgid) || event.kind == 6)
        {
            let maps = fs::read_to_string(format!("/proc/{tgid}/maps"));
            let exe = fs::read_link(format!("/proc/{tgid}/exe"));
            self.collected.mappings.push(
                json!({"identity":event.identity,"runtime_id":event.subject,
                "sample_ns":event.timestamp_ns,"event_kind":event.kind,"capture_ns":now_ns()?,
                "maps":maps.as_ref().ok(),"exe":exe.as_ref().ok(),
                "error":maps.as_ref().err().map(|error|error.to_string())}),
            );
            if maps.is_ok() {
                self.seen.insert(tgid);
            }
        }
        Ok(())
    }

    fn native(&mut self, event: Event) -> anyhow::Result<()> {
        self.collected.native_seen += 1;
        let admitted = |thread| {
            self.targets
                .get(&thread)
                .is_some_and(|birth| event.timestamp_ns >= *birth)
        };
        if admitted(event.subject) || (event.kind == 2 && admitted(event.values[0])) {
            self.record(event)?;
        } else {
            self.collected.native_excluded += 1;
        }
        Ok(())
    }

    fn trim_window(&mut self) {
        if let Some((begin, end)) = self.collected.window {
            self.records.retain(|event| {
                if matches!(event.kind, 5 | 6) {
                    return true;
                }
                if event.kind == 1 && event.timestamp_ns.saturating_add(event.values[1]) > end {
                    self.collected.boundary_syscalls += 1;
                    return false;
                }
                (begin..=end).contains(&event.timestamp_ns)
            });
            self.collected.count = self.records.len() as u64;
            self.collected.kinds.clear();
            for event in &self.records {
                *self.collected.kinds.entry(event.kind).or_insert(0) += 1;
            }
        }
    }

    fn finish(mut self) -> anyhow::Result<Collected> {
        // Capture has closed before serialization or compression starts. The
        // bounded vector owns observations, not another scheduler state model.
        self.collected.event_capacity_bytes =
            self.records.capacity() * core::mem::size_of::<Event>();
        let mut writer = GzEncoder::new(
            BufWriter::new(File::create(&self.collected.path)?),
            Compression::fast(),
        );
        for event in self.records {
            let mut words = [0; 20];
            words[..4].copy_from_slice(&[
                event.kind,
                event.timestamp_ns,
                event.identity,
                event.subject,
            ]);
            words[4..12].copy_from_slice(&event.values);
            words[12..].copy_from_slice(&event.stack);
            let mut encoded = [0; 160];
            for (index, word) in words.into_iter().enumerate() {
                encoded[index * 8..index * 8 + 8].copy_from_slice(&word.to_le_bytes());
            }
            writer.write_all(&encoded)?;
        }
        writer.finish()?.flush()?;
        Ok(self.collected)
    }
}

pub fn now_ns() -> anyhow::Result<u64> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the syscall initializes this exact writable timespec.
    ensure!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } == 0,
        "clock_gettime failed: {}",
        std::io::Error::last_os_error()
    );
    Ok(time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64)
}

fn trace_path(name: &str) -> PathBuf {
    let primary = PathBuf::from(format!("/sys/kernel/tracing/{name}"));
    if primary.exists() {
        primary
    } else {
        PathBuf::from(format!("/sys/kernel/debug/tracing/{name}"))
    }
}

fn health() -> anyhow::Result<(u64, Vec<(u64, u64)>)> {
    // Every lookup owns an immutable health snapshot. One bounded read also
    // rejects unexpectedly large CPU topologies instead of accepting a prefix.
    let mut buffer = [0; 65536];
    let count = File::open(trace_path("observability_health"))?.read(&mut buffer)?;
    ensure!(
        count < buffer.len(),
        "observation health snapshot exceeds read bound"
    );
    let text = std::str::from_utf8(&buffer[..count])?;
    let mut lines = text.lines();
    ensure!(
        lines.next() == Some("schema 2"),
        "unsupported observation schema"
    );
    let (_, drops) = lines
        .next()
        .context("missing drop field")?
        .split_once(' ')
        .context("invalid drop field")?;
    let _pending = lines.next().context("missing backlog field")?;
    let positions = lines
        .map(|line| {
            let words = line.split_whitespace().collect::<Vec<_>>();
            ensure!(
                words.len() == 4 && words[0] == "cpu",
                "invalid CPU watermark"
            );
            Ok((words[2].parse()?, words[3].parse()?))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    ensure!(!positions.is_empty(), "no replay watermarks");
    Ok((drops.parse()?, positions))
}

pub fn check_stream_exclusive() -> anyhow::Result<()> {
    let result = File::open(trace_path("observability_events"));
    ensure!(
        matches!(result, Err(ref error) if error.raw_os_error() == Some(libc::EBUSY)),
        "native observation stream admitted a second reader or returned the wrong error"
    );
    Ok(())
}

pub struct HealthSnapshot {
    file: File,
    initial: Vec<u8>,
}

impl HealthSnapshot {
    pub fn capture() -> anyhow::Result<Self> {
        let mut file = File::open(trace_path("observability_health"))?;
        let mut initial = Vec::new();
        file.read_to_end(&mut initial)?;
        Ok(Self { file, initial })
    }

    pub fn verify(mut self) -> anyhow::Result<()> {
        self.file.seek(SeekFrom::Start(0))?;
        let mut repeated = Vec::new();
        self.file.read_to_end(&mut repeated)?;
        ensure!(
            self.initial == repeated,
            "health snapshot changed while its file was open"
        );
        Ok(())
    }
}

pub fn require_schema() -> anyhow::Result<()> {
    health().map(|_| ())
}

impl Collector {
    pub fn start(bpf: &mut Ebpf, deferred: bool) -> anyhow::Result<Self> {
        let initial_drops = health()?.0;
        let mut events: PerfEventArray<_> =
            PerfEventArray::try_from(bpf.take_map("EVENTS").context("EVENTS missing")?)?;
        let mut buffers = Vec::new();
        for cpu in aya::util::online_cpus().map_err(|(_, error)| error)? {
            buffers.push(events.open(cpu, Some(256))?);
        }
        // Enable capture only after perf buffers and their kernel mappings
        // are ready; startup allocation must not starve an active source ring.
        let mut native = if deferred {
            None
        } else {
            Some(File::open(trace_path("observability_events"))?)
        };
        let stop = Arc::new(AtomicBool::new(false));
        let finished = stop.clone();
        let (control, commands) = mpsc::channel();
        let (ready, identity) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("profile-drain".into())
            .spawn(move || {
                // SAFETY: gettid has no pointer arguments.
                let tid = unsafe { libc::syscall(libc::SYS_gettid) } as u64;
                let mut sink =
                    Sink::new(PathBuf::from(format!("/tmp/venuos-observation-{tid}.gz")));
                if deferred {
                    sink.limit = 2_000_000;
                    sink.records.try_reserve_exact(sink.limit as usize)?;
                }
                let mut window_drops = initial_drops;
                let mut closing: Option<ClosingWindow> = None;
                ready.send(tid).context("publish collector TID")?;
                let mut chunk = [0; 160 * 1024];
                loop {
                    let stopping = finished.load(Ordering::Acquire);
                    match commands.try_recv() {
                        Ok(CaptureCommand::Begin(reply)) => {
                            ensure!(
                                native.is_none() && sink.collected.window.is_none(),
                                "capture already started"
                            );
                            window_drops = health()?.0;
                            native = Some(File::open(trace_path("observability_events"))?);
                            let begin = now_ns()?;
                            sink.collected.window = Some((begin, u64::MAX));
                            reply.send(begin).context("publish capture start")?;
                        }
                        Ok(CaptureCommand::End(end, reply)) => {
                            let (begin, _) =
                                sink.collected.window.context("capture not started")?;
                            sink.collected.window = Some((begin, end));
                            closing = Some(ClosingWindow {
                                target: health()?.1,
                                started: Instant::now(),
                                reply,
                            });
                        }
                        Err(mpsc::TryRecvError::Empty) => {}
                        Err(mpsc::TryRecvError::Disconnected) if !stopping => {
                            anyhow::bail!("capture controller disconnected")
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {}
                    }
                    // A fork's perf record is published before child activation.
                    // Read native records first, then consume each perf head
                    // snapshot in full: every fork preceding this native batch
                    // has then been observed, even if the child migrated CPUs.
                    let count = match native.as_mut() {
                        Some(file) => file.read(&mut chunk)?,
                        None => 0,
                    };
                    ensure!(
                        count.is_multiple_of(160),
                        "partial native observation record"
                    );
                    let mut any = count != 0;
                    let mut error = None;
                    for buffer in &mut buffers {
                        let _: std::ops::ControlFlow<()> = buffer.try_fold((), |(), record| {
                            match record {
                                PerfEvent::Lost { count } => sink.collected.lost += count,
                                PerfEvent::Sample { head, tail } => {
                                    any = true;
                                    if let Some(event) = decode(head, tail) {
                                        if let Err(failure) = sink.record(event) {
                                            error = Some(failure);
                                        }
                                    } else {
                                        sink.collected.lost += 1;
                                    }
                                }
                            }
                            std::ops::ControlFlow::Continue(())
                        });
                    }
                    if let Some(error) = error {
                        return Err(error);
                    }
                    for record in chunk[..count].as_chunks::<160>().0 {
                        if let Some(event) = decode(record, &[]) {
                            sink.native(event)?;
                        } else {
                            sink.collected.lost += 1;
                        }
                    }
                    if let Some(window) = &closing {
                        let (drops, positions) = health()?;
                        ensure!(
                            window.started.elapsed() < Duration::from_secs(10),
                            "window watermark did not drain"
                        );
                        if positions
                            .iter()
                            .zip(&window.target)
                            .all(|((_, done), (head, _))| done >= head)
                        {
                            drop(native.take());
                            sink.collected.source_drops = drops - window_drops;
                            // Remove any tail records already read before End arrived.
                            sink.trim_window();
                            if let Some(window) = closing.take() {
                                window.reply.send(()).context("publish capture end")?;
                            }
                        }
                    }
                    // Main has acknowledged the end-of-window native heads
                    // and detached BPF before setting stop. Finish one complete
                    // batch whose perf snapshots follow that publication; do
                    // not wait for unrelated global scheduler traffic to stop.
                    if stopping {
                        break;
                    }
                    if !any {
                        thread::sleep(Duration::from_millis(2));
                    }
                }
                // Closing the final descriptor disables native capture even on
                // errors/panics. Only post-window observer work can remain queued.
                drop(native);
                sink.finish()
            })?;
        let tid = identity.recv().context("collector failed before startup")?;
        Ok(Self {
            stop,
            worker,
            tid,
            initial_drops,
            control,
        })
    }

    pub fn begin_window(&self) -> anyhow::Result<u64> {
        let (reply, response) = mpsc::sync_channel(1);
        self.control.send(CaptureCommand::Begin(reply))?;
        response.recv().context("collector failed opening window")
    }

    pub fn end_window(&self, end: u64) -> anyhow::Result<()> {
        let (reply, response) = mpsc::sync_channel(1);
        self.control.send(CaptureCommand::End(end, reply))?;
        response.recv().context("collector failed closing window")
    }

    pub fn drain_deferred(&self) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(2);
        let target = health()?.1;
        loop {
            let (drops, positions) = health()?;
            ensure!(
                drops == self.initial_drops,
                "deferred observation lost {} records",
                drops - self.initial_drops
            );
            if positions.len() == target.len()
                && positions
                    .iter()
                    .zip(&target)
                    .all(|((_, done), (head, _))| done >= head)
            {
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "observation watermark did not drain"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    pub fn finish(self, phase: &str, begin: u64, end: u64) -> anyhow::Result<()> {
        self.stop.store(true, Ordering::Release);
        let collected = self
            .worker
            .join()
            .map_err(|_| anyhow::anyhow!("collector panicked"))??;
        let drops = if collected.window.is_some() {
            collected.source_drops
        } else {
            health()?.0 - self.initial_drops
        };
        let (begin, end) = collected.window.unwrap_or((begin, end));
        println!(
            "VENUOS_OBSERVATION_META {}",
            json!({"format":if collected.window.is_some() {2} else {1},"phase":phase,"begin_ns":begin,"end_ns":end,
            "events":collected.count,"lost":collected.lost + collected.capacity_rejected,"transport_lost":collected.lost,
            "capacity_rejected":collected.capacity_rejected,"boundary_syscalls":collected.boundary_syscalls,
            "deferred_dropped_delta":drops,
            "kinds":collected.kinds,"capture_backend":"native-percpu-ring+syscall-bpf-perf",
            "scope_policy":"generation tree; native read precedes complete perf-head snapshots before filtering",
            "native_records_seen":collected.native_seen,"native_records_outside_tree":collected.native_excluded,
            "buffered_event_capacity_bytes":collected.event_capacity_bytes,
            "storage_policy":"bounded RAM during capture; gzip after native descriptor closes",
            "cpu_policy":"timer-opportunity-per-cpu-at-most-20Hz","stack_limit":8,
            "mapping_policy":"process snapshots with capture timestamps; unresolved mappings remain unknown"})
        );
        export("EVENTS", &collected.path)?;
        let maps_path = collected.path.with_extension("maps.gz");
        let mut encoder = GzEncoder::new(File::create(&maps_path)?, Compression::fast());
        serde_json::to_writer(&mut encoder, &collected.mappings)?;
        encoder.finish()?;
        export("MAPPINGS", &maps_path)?;
        ensure!(
            collected.lost == 0,
            "perf transport lost {} records",
            collected.lost
        );
        ensure!(
            collected.capacity_rejected == 0,
            "capture capacity rejected {} records",
            collected.capacity_rejected
        );
        ensure!(collected.count > 0, "no observation events collected");
        ensure!(drops == 0, "deferred capture lost {} records", drops);
        println!("VENUOS_OBSERVATION_PASS");
        Ok(())
    }
}

fn export(kind: &str, path: &PathBuf) -> anyhow::Result<()> {
    let mut file = File::open(path)?;
    let bytes = file.metadata()?.len();
    ensure!(
        bytes <= 512 * 1024 * 1024,
        "observation artifact exceeds export bound"
    );
    println!("VENUOS_ARTIFACT_BEGIN kind={kind} bytes={bytes} encoding=base64-gzip");
    let mut chunk = [0; 768];
    loop {
        let count = file.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        println!("VENUOS_ARTIFACT_DATA {}", STANDARD.encode(&chunk[..count]));
    }
    println!("VENUOS_ARTIFACT_END kind={kind}");
    Ok(())
}

fn decode(head: &[u8], tail: &[u8]) -> Option<Event> {
    let mut bytes = [0; 160];
    if head.len() >= 160 {
        bytes.copy_from_slice(&head[..160]);
    } else if head.len() + tail.len() >= 160 {
        let (first, last) = bytes.split_at_mut(head.len());
        first.copy_from_slice(head);
        last.copy_from_slice(&tail[..160 - head.len()]);
    } else {
        return None;
    }
    let words: [u64; 20] = std::array::from_fn(|index| {
        let mut value = [0; 8];
        value.copy_from_slice(&bytes[index * 8..index * 8 + 8]);
        u64::from_le_bytes(value)
    });
    let mut event = Event {
        kind: words[0],
        timestamp_ns: words[1],
        identity: words[2],
        subject: words[3],
        ..Event::default()
    };
    event.values.copy_from_slice(&words[4..12]);
    event.stack.copy_from_slice(&words[12..]);
    if !(1..=6).contains(&event.kind) || event.timestamp_ns == 0 {
        return None;
    }
    Some(event)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_rejection_preserves_identity_and_saved_count() {
        let mut sink = Sink::new(PathBuf::from("unused.gz"));
        sink.collected.count = 8_000_000;
        sink.record(Event {
            kind: 5,
            timestamp_ns: 10,
            subject: 42,
            ..Event::default()
        })
        .unwrap();
        assert_eq!(sink.collected.count, 8_000_000);
        assert_eq!(sink.targets.get(&42), Some(&10));
        assert!(sink.records.is_empty());
    }

    #[test]
    fn window_retains_context_and_censors_crossing_syscalls() {
        let mut sink = Sink::new(PathBuf::from("unused.gz"));
        sink.record(Event {
            kind: 5,
            timestamp_ns: 10,
            subject: 42,
            ..Event::default()
        })
        .unwrap();
        sink.collected.window = Some((20, u64::MAX));
        let sample = Event {
            kind: 4,
            timestamp_ns: 30,
            subject: 42,
            ..Event::default()
        };
        sink.native(sample).unwrap();
        sink.record(Event {
            kind: 1,
            timestamp_ns: 25,
            subject: 42,
            values: [98, 100, 0, 0, 0, 0, 0, 0],
            ..Event::default()
        })
        .unwrap();
        sink.collected.window = Some((20, 40));
        sink.trim_window();
        sink.native(Event {
            timestamp_ns: 50,
            ..sample
        })
        .unwrap();
        sink.record(Event {
            kind: 1,
            timestamp_ns: 35,
            subject: 42,
            values: [98, 100, 0, 0, 0, 0, 0, 0],
            ..Event::default()
        })
        .unwrap();
        assert_eq!(sink.collected.count, 2);
        assert_eq!(sink.collected.boundary_syscalls, 2);
        assert_eq!(
            sink.records.iter().map(|e| e.kind).collect::<Vec<_>>(),
            [5, 4]
        );
        assert_eq!(sink.collected.capacity_rejected, 0);
    }

    #[test]
    fn native_scope_preserves_both_switch_endpoints_after_fork_admission() {
        let mut sink = Sink::new(PathBuf::from("unused-in-memory-test.gz"));
        let wake = Event {
            kind: 3,
            timestamp_ns: 10,
            subject: 42,
            ..Event::default()
        };
        sink.native(wake).unwrap();
        sink.record(Event {
            kind: 5,
            timestamp_ns: 11,
            subject: 42,
            ..Event::default()
        })
        .unwrap();
        // A late-arriving native record from before admission stays excluded.
        sink.native(wake).unwrap();
        let mut incoming = Event {
            kind: 2,
            timestamp_ns: 12,
            subject: 100,
            ..Event::default()
        };
        incoming.values[0] = 42;
        sink.native(incoming).unwrap();
        sink.native(Event {
            timestamp_ns: 13,
            ..wake
        })
        .unwrap();
        sink.native(Event {
            kind: 4,
            timestamp_ns: 14,
            subject: 999,
            ..Event::default()
        })
        .unwrap();
        assert_eq!(sink.collected.count, 3);
        assert_eq!(
            sink.records
                .iter()
                .map(|event| event.kind)
                .collect::<Vec<_>>(),
            [5, 2, 3]
        );
        assert_eq!(sink.collected.native_seen, 5);
        assert_eq!(sink.collected.native_excluded, 3);
        assert_eq!(sink.collected.lost, 0);
    }
}
