use ax_tracepoint::{TraceFilterFile, TracePoint, TracePointEnableFile};
use axfs_ng_vfs::{VfsError, VfsResult};

use crate::{
    pseudofs::DirectRwFsFileOps,
    sync::Mutex,
    tracepoint::{KernelExtTracePoint, KernelTraceAux},
};

/// File representing the `enable` attribute of a tracepoint event.
pub struct EventEnableObj {
    file: TracePointEnableFile,
    ext_tp: KernelExtTracePoint,
    tp: &'static TracePoint<KernelTraceAux>,
}

impl EventEnableObj {
    /// Create a new `EventEnableObj` instance.
    pub fn new(ext_tp: KernelExtTracePoint) -> Self {
        let tp = ext_tp.trace_point();
        EventEnableObj {
            file: TracePointEnableFile::new(),
            ext_tp,
            tp,
        }
    }
}

impl DirectRwFsFileOps for EventEnableObj {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> VfsResult<usize> {
        let enable_value = self.file.read(self.tp);
        let offset = offset as usize;
        if offset >= enable_value.len() {
            return Ok(0);
        }
        let len = buf.len().min(enable_value.len() - offset);
        buf[..len].copy_from_slice(&enable_value.as_bytes()[offset..offset + len]);
        Ok(len)
    }

    fn write_at(&self, buf: &[u8], _offset: u64) -> VfsResult<usize> {
        if buf.is_empty() {
            return Err(VfsError::InvalidInput);
        }
        let value = match core::str::from_utf8(buf)
            .map_err(|_| VfsError::InvalidInput)?
            .trim()
        {
            "0" => '0',
            "1" => '1',
            _ => return Err(VfsError::InvalidInput),
        };

        self.ext_tp.update(|ext_tp| self.file.write(ext_tp, value));
        Ok(buf.len())
    }
}

/// File representing the `filter` attribute of a tracepoint event.
pub struct EventFilterObj {
    file: Mutex<TraceFilterFile>,
    ext_tp: KernelExtTracePoint,
}

impl EventFilterObj {
    /// Create a new `EventFilterObj` instance.
    pub fn new(ext_tp: KernelExtTracePoint) -> Self {
        EventFilterObj {
            file: Mutex::new(TraceFilterFile::new()),
            ext_tp,
        }
    }
}

impl DirectRwFsFileOps for EventFilterObj {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> VfsResult<usize> {
        let filter_value = self.file.lock().read();
        let offset = offset as usize;
        if offset >= filter_value.len() {
            return Ok(0);
        }
        let len = buf.len().min(filter_value.len() - offset);
        buf[..len].copy_from_slice(&filter_value.as_bytes()[offset..offset + len]);
        Ok(len)
    }

    fn write_at(&self, buf: &[u8], _offset: u64) -> VfsResult<usize> {
        let filter_str = core::str::from_utf8(buf).map_err(|_| VfsError::InvalidInput)?;
        let mut file = self.file.lock();
        self.ext_tp
            .update(|ext_tp| file.write(ext_tp, filter_str))
            .map_err(|_| VfsError::InvalidInput)?;
        Ok(buf.len())
    }
}

/// File representing the `max_record` attribute of the trace command line cache.
pub struct TraceCmdLineSizeObj;

impl DirectRwFsFileOps for TraceCmdLineSizeObj {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> VfsResult<usize> {
        let max_record = super::TRACE_STATE.cmdline_cache.lock().max_record();
        let str = alloc::format!("{max_record}\n");
        let str_bytes = str.as_bytes();
        let offset = offset as usize;
        if offset >= str_bytes.len() {
            return Ok(0);
        }
        let len = buf.len().min(str_bytes.len() - offset);
        buf[..len].copy_from_slice(&str_bytes[offset..offset + len]);
        Ok(len)
    }

    fn write_at(&self, buf: &[u8], _offset: u64) -> VfsResult<usize> {
        let max_record_str = core::str::from_utf8(buf).map_err(|_| VfsError::InvalidInput)?;
        let max_record = max_record_str
            .trim_ascii()
            .parse()
            .map_err(|_| VfsError::InvalidInput)?;
        super::TRACE_STATE
            .cmdline_cache
            .lock()
            .set_max_record(max_record);
        Ok(buf.len())
    }
}

/// Captures counters once for an immutable health-file directory entry.
pub(super) fn observability_health_snapshot() -> alloc::string::String {
    let mut text = alloc::format!(
        "schema 2\ndeferred_dropped {}\npending {}\n",
        super::sched::dropped(),
        super::sched::pending()
    );
    use core::fmt::Write;
    for (cpu, (head, replayed)) in super::sched::positions().into_iter().enumerate() {
        let _ = writeln!(text, "cpu {cpu} {head} {replayed}");
    }
    text
}

#[cfg(feature = "venuos-fault-metrics")]
mod fault_metrics {
    use alloc::{string::String, sync::Arc};

    use ax_runtime::hal::time::monotonic_time_nanos;
    use axfs_ng_vfs::{NodePermission, VfsError, VfsResult};
    use venuos_fault_metrics::Window;

    use crate::{
        pseudofs::{DirMapping, DirectRwFsFileOps, SeqObject, SimpleFs, SpecialFsFile},
        sync::Mutex,
    };

    static WINDOW: Mutex<Window> = Mutex::new(Window::new());

    fn authorize() -> VfsResult<()> {
        let current = crate::task::try_current_user_task()
            .ok()
            .flatten()
            .ok_or(VfsError::PermissionDenied)?;
        let thread = current.as_thread();
        if !thread.cred().has_cap_sys_admin()
            || !thread.proc_data.namespace_snapshot().in_initial_user_ns()
        {
            return Err(VfsError::PermissionDenied);
        }
        Ok(())
    }

    struct StartWindow;

    impl DirectRwFsFileOps for StartWindow {
        fn read_at(&self, _buf: &mut [u8], _offset: u64) -> VfsResult<usize> {
            Err(VfsError::InvalidInput)
        }

        fn write_at(&self, buf: &[u8], offset: u64) -> VfsResult<usize> {
            authorize()?;
            let mut fields = core::str::from_utf8(buf)
                .map_err(|_| VfsError::InvalidInput)?
                .split_ascii_whitespace();
            let parse = |s: &str| s.parse::<u64>().map_err(|_| VfsError::InvalidInput);
            let seconds = parse(fields.next().ok_or(VfsError::InvalidInput)?)?;
            let (device, inode) = match (fields.next(), fields.next(), fields.next()) {
                (None, None, None) => (0, 0),
                (Some(device), Some(inode), None) => (parse(device)?, parse(inode)?),
                _ => return Err(VfsError::InvalidInput),
            };
            if offset != 0 || !(1..=60).contains(&seconds) {
                return Err(VfsError::InvalidInput);
            }
            if !WINDOW
                .lock()
                .start(seconds, device, inode, monotonic_time_nanos)
            {
                return Err(VfsError::ResourceBusy);
            }
            Ok(buf.len())
        }
    }

    fn snapshot() -> VfsResult<String> {
        authorize()?;
        WINDOW
            .lock()
            .report(monotonic_time_nanos)
            .ok_or(VfsError::ResourceBusy)
    }

    pub(super) fn register(root: &mut DirMapping, fs: Arc<SimpleFs>) {
        root.add(
            "fault_metrics_window",
            SpecialFsFile::new_regular_with_perm(
                fs.clone(),
                StartWindow,
                NodePermission::from_bits_truncate(0o200),
            ),
        );
        root.add_dynamic("fault_metrics_report", move || {
            let report = snapshot();
            SpecialFsFile::new_regular_with_perm(
                fs.clone(),
                SeqObject::new(move || report.clone()),
                NodePermission::from_bits_truncate(0o400),
            )
            .into()
        });
    }
}

#[cfg(feature = "venuos-fault-metrics")]
pub(super) fn register_fault_metrics(
    root: &mut crate::pseudofs::DirMapping,
    fs: alloc::sync::Arc<crate::pseudofs::SimpleFs>,
) {
    fault_metrics::register(root, fs);
}
