use alloc::sync::Arc;
use core::{
    any::Any,
    mem::offset_of,
    sync::atomic::{AtomicU32, AtomicU64, Ordering},
};

use ax_fs_ng::vfs::FileBackend;
use axfs_ng_vfs::{DeviceId, NodeFlags, VfsError, VfsResult};
#[cfg(feature = "ext4")]
use axfs_ng_vfs::{Filesystem, WeakFilesystem};
use linux_raw_sys::{
    general::{O_ACCMODE, O_RDONLY},
    ioctl::{
        BLKFLSBUF, BLKGETSIZE, BLKGETSIZE64, BLKIOMIN, BLKIOOPT, BLKPG, BLKRAGET, BLKRASET,
        BLKROGET, BLKROSET, BLKRRPART, BLKSSZGET,
    },
    loop_device::{
        LO_FLAGS_AUTOCLEAR, LO_FLAGS_PARTSCAN, LO_FLAGS_READ_ONLY, LOOP_CHANGE_FD, LOOP_CLR_FD,
        LOOP_CONFIGURE, LOOP_GET_STATUS, LOOP_GET_STATUS64, LOOP_SET_BLOCK_SIZE, LOOP_SET_CAPACITY,
        LOOP_SET_FD, LOOP_SET_STATUS, LOOP_SET_STATUS64, loop_config, loop_info, loop_info64,
    },
};

use crate::{
    file::{FileLike, get_file_like},
    mm::{UserPtr, VmMutPtr, VmPtr},
    pseudofs::{DeviceMmap, DeviceOps},
    sync::Mutex,
};

pub(crate) const LOOP_COUNT: usize = 16;

/// The block nodes, sysfs and loop-control all observe the same bindings.
pub(crate) static DEVICES: ax_lazyinit::LazyLock<[Arc<LoopDevice>; LOOP_COUNT]> =
    ax_lazyinit::LazyLock::new(|| {
        core::array::from_fn(|i| Arc::new(LoopDevice::new(i as u32, DeviceId::new(7, i as u32))))
    });

pub(crate) struct LoopControl;

impl DeviceOps for LoopControl {
    fn read_at(&self, _: &mut [u8], _: u64) -> VfsResult<usize> {
        Err(VfsError::InvalidInput)
    }
    fn write_at(&self, _: &[u8], _: u64) -> VfsResult<usize> {
        Err(VfsError::InvalidInput)
    }
    fn ioctl(&self, _: &crate::task::UserTaskRef, cmd: u32, arg: usize) -> VfsResult<usize> {
        use linux_raw_sys::loop_device::{LOOP_CTL_ADD, LOOP_CTL_GET_FREE, LOOP_CTL_REMOVE};
        match cmd {
            // Lookup is advisory. Only binding under the state lock claims a slot.
            LOOP_CTL_GET_FREE => DEVICES
                .iter()
                .position(|dev| dev.state.lock().binding.is_none())
                .ok_or(VfsError::NoSuchDevice),
            LOOP_CTL_ADD if arg < LOOP_COUNT => Err(VfsError::AlreadyExists),
            LOOP_CTL_REMOVE if arg >= LOOP_COUNT => Err(VfsError::NoSuchDevice),
            LOOP_CTL_ADD | LOOP_CTL_REMOVE => Err(VfsError::OperationNotSupported),
            _ => Err(VfsError::NotATty),
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct LoopStats {
    timing: crate::sync::RawSpinLock<LoopTiming>,
    reads: AtomicU64,
    sectors_read: AtomicU64,
    writes: AtomicU64,
    sectors_written: AtomicU64,
    flushes: AtomicU64,
}

static STATS: [LoopStats; LOOP_COUNT] = [const {
    LoopStats {
        timing: crate::sync::RawSpinLock::new(LoopTiming {
            active: 0,
            since: 0,
            busy: 0,
            weighted: 0,
            elapsed: [0; 3],
        }),
        reads: AtomicU64::new(0),
        sectors_read: AtomicU64::new(0),
        writes: AtomicU64::new(0),
        sectors_written: AtomicU64::new(0),
        flushes: AtomicU64::new(0),
    }
}; LOOP_COUNT];

struct LoopTiming {
    active: u64,
    since: u64,
    busy: u64,
    weighted: u64,
    elapsed: [u64; 3],
}

impl LoopTiming {
    fn update(&mut self) -> u64 {
        let now = ax_runtime::hal::time::monotonic_time().as_nanos() as u64;
        let span = now.saturating_sub(self.since);
        if self.active != 0 {
            self.busy += span;
            self.weighted += span * self.active;
        }
        self.since = now;
        now
    }
}

/// Include failed requests in busy time and handle overlapping I/O once.
struct LoopRequest(&'static LoopStats, usize, u64);

impl LoopRequest {
    fn begin(index: u32, kind: usize) -> Self {
        let stats = &STATS[index as usize];
        let mut time = stats.timing.lock_irqsave();
        let start = time.update();
        time.active += 1;
        Self(stats, kind, start)
    }
}

impl Drop for LoopRequest {
    fn drop(&mut self) {
        let mut time = self.0.timing.lock_irqsave();
        let end = time.update();
        time.active -= 1;
        time.elapsed[self.1] += end.saturating_sub(self.2);
    }
}

pub(crate) fn stat_line(index: usize) -> alloc::string::String {
    let s = &STATS[index];
    let (elapsed, active, busy, weighted) = {
        let mut t = s.timing.lock_irqsave();
        t.update();
        (t.elapsed, t.active, t.busy, t.weighted)
    };
    // Linux diskstats uses 512-byte sectors and milliseconds.
    let ms = |ns: u64| ns / 1_000_000;
    alloc::format!(
        "{} 0 {} {} {} 0 {} {} {} {} {} 0 0 0 0 {} {}\n",
        s.reads.load(Ordering::Relaxed),
        s.sectors_read.load(Ordering::Relaxed),
        ms(elapsed[0]),
        s.writes.load(Ordering::Relaxed),
        s.sectors_written.load(Ordering::Relaxed),
        ms(elapsed[1]),
        active,
        ms(busy),
        ms(weighted),
        s.flushes.load(Ordering::Relaxed),
        ms(elapsed[2])
    )
}

fn vm_error_to_vfs(error: starry_vm::VmError) -> VfsError {
    crate::StarryError::from(error).into()
}

/// HDIO_GETGEO ioctl command (get drive geometry).
/// Not defined in linux-raw-sys, so we use the standard value directly.
const HDIO_GETGEO: u32 = 0x0301;

/// /dev/loopX devices
pub struct LoopDevice {
    number: u32,
    dev_id: DeviceId,
    // Binding publication and open/close transitions share one lock.
    state: Mutex<LoopState>,
    // This sleeping lock serializes superblock creation, outside the binding
    // lock. A weak reference cannot keep a detached mount or its lease alive.
    #[cfg(feature = "ext4")]
    filesystem: Mutex<Option<WeakFilesystem>>,
    ra: AtomicU32,
}

type LoopOwner = Option<Arc<ax_cgroup::MemoryAccount>>;

fn backing_io<T>(owner: LoopOwner, run: impl FnOnce() -> T) -> T {
    if ax_cgroup::memory_active()
        && let Ok(Some(task)) = crate::task::try_current_user_task()
    {
        return task.as_thread().with_loop_owner(owner, run);
    }
    run()
}

struct LoopBinding {
    owner: LoopOwner,
    file: FileBackend,
    file_name: [u8; 64],
    flags: u32,
    readonly_file: bool,
    offset: u64,
    limit: u64,
    capacity: u64,
    block_size: u32,
}

const MUTABLE: u32 = LO_FLAGS_AUTOCLEAR as u32 | LO_FLAGS_PARTSCAN as u32;

fn block_size(size: u32) -> VfsResult<u32> {
    if !(512..=4096).contains(&size) || !size.is_power_of_two() {
        return Err(VfsError::InvalidInput);
    }
    Ok(size)
}

fn capacity(len: u64, offset: u64, limit: u64) -> VfsResult<u64> {
    if offset > i64::MAX as u64 || limit > i64::MAX as u64 {
        return Err(VfsError::ValueOverflow);
    }
    let available = len.saturating_sub(offset);
    Ok((if limit == 0 {
        available
    } else {
        available.min(limit)
    }) & !511)
}

impl LoopBinding {
    fn update(&mut self, flags: u32, offset: u64, limit: u64, name: [u8; 64]) -> VfsResult<()> {
        let size = capacity(self.file.len()?, offset, limit)?;
        self.offset = offset;
        self.limit = limit;
        self.capacity = size;
        self.file_name = name;
        // A status update cannot grant write access or turn off PARTSCAN.
        self.flags = (self.flags & !(LO_FLAGS_AUTOCLEAR as u32)) | (flags & MUTABLE);
        Ok(())
    }
    fn window(&self, pos: u64, count: usize) -> (FileBackend, u64, usize, LoopOwner) {
        let len = self.capacity.saturating_sub(pos).min(count as u64);
        (
            self.file.clone(),
            self.offset.saturating_add(pos),
            len as usize,
            self.owner.clone(),
        )
    }
}

#[derive(Default)]
struct LoopState {
    binding: Option<LoopBinding>,
    openers: usize,
    exclusive: bool,
}

impl LoopState {
    fn binding(&self) -> VfsResult<&LoopBinding> {
        self.binding.as_ref().ok_or(VfsError::NoSuchDeviceOrAddress)
    }

    fn binding_mut(&mut self) -> VfsResult<&mut LoopBinding> {
        self.binding.as_mut().ok_or(VfsError::NoSuchDeviceOrAddress)
    }
}

impl LoopDevice {
    pub(crate) fn new(number: u32, dev_id: DeviceId) -> Self {
        Self {
            number,
            dev_id,
            state: Mutex::new(LoopState::default()),
            #[cfg(feature = "ext4")]
            filesystem: Mutex::new(None),
            ra: AtomicU32::new(512),
        }
    }

    pub(crate) fn is_read_only(&self) -> VfsResult<bool> {
        Ok(self.state.lock().binding()?.flags & LO_FLAGS_READ_ONLY as u32 != 0)
    }

    #[cfg(feature = "ext4")]
    pub(crate) fn mounted_filesystem(
        &self,
        read_only: bool,
        create: impl FnOnce() -> VfsResult<Filesystem>,
    ) -> VfsResult<Filesystem> {
        let mut mounted = self.filesystem.lock();
        if let Some(filesystem) = mounted.as_ref().and_then(WeakFilesystem::upgrade) {
            if filesystem.is_readonly() != read_only {
                return Err(VfsError::ResourceBusy);
            }
            return Ok(filesystem);
        }
        let filesystem = create()?;
        *mounted = Some(filesystem.downgrade());
        Ok(filesystem)
    }

    fn backing(file: &crate::file::File) -> VfsResult<FileBackend> {
        let backend = file.inner().backend()?;
        if backend.location().node_type() != axfs_ng_vfs::NodeType::RegularFile
            || file.open_flags() & O_ACCMODE == linux_raw_sys::general::O_WRONLY
        {
            return Err(VfsError::InvalidInput);
        }
        Ok(backend.clone())
    }

    fn bind(&self, file: &crate::file::File, info: &loop_info64, block: u32) -> VfsResult<()> {
        let backend = Self::backing(file)?;
        let mut flags = info.lo_flags;
        if flags & !(MUTABLE | LO_FLAGS_READ_ONLY as u32) != 0 || info.lo_encrypt_type != 0 {
            return Err(VfsError::InvalidInput);
        }
        let readonly_file =
            file.open_flags() & O_ACCMODE == O_RDONLY || backend.location().is_readonly();
        if readonly_file {
            flags |= LO_FLAGS_READ_ONLY as u32;
        }
        let size = capacity(backend.len()?, info.lo_offset, info.lo_sizelimit)?;
        let block = if block == 0 { 512 } else { block_size(block)? };
        let mut state = self.state.lock();
        if state.binding.is_some() {
            return Err(VfsError::ResourceBusy);
        }
        state.binding = Some(LoopBinding {
            owner: crate::task::current_user_task().as_thread().memory_owner(),
            file: backend,
            file_name: info.lo_file_name,
            readonly_file,
            offset: info.lo_offset,
            limit: info.lo_sizelimit,
            capacity: size,
            block_size: block,
            flags,
        });
        Ok(())
    }

    pub(crate) fn attribute(&self, key: &str) -> VfsResult<alloc::string::String> {
        let state = self.state.lock();
        let binding = state.binding().ok();
        let value = match key {
            "size" => binding.map_or(0, |b| b.capacity / 512),
            "ro" => binding.is_some_and(|b| b.flags & LO_FLAGS_READ_ONLY as u32 != 0) as u64,
            "logical_block_size" | "physical_block_size" | "minimum_io_size" => {
                binding.map_or(512, |b| b.block_size as u64)
            }
            "backing_file" => {
                let file = state.binding()?.file.clone();
                drop(state);
                return Ok(alloc::format!("{}\n", file.location().absolute_path()?));
            }
            "offset" => state.binding()?.offset,
            "sizelimit" => state.binding()?.limit,
            "partscan" => (state.binding()?.flags & LO_FLAGS_PARTSCAN as u32 != 0) as u64,
            "autoclear" => (state.binding()?.flags & LO_FLAGS_AUTOCLEAR as u32 != 0) as u64,
            _ => return Err(VfsError::NotFound),
        };
        Ok(alloc::format!("{value}\n"))
    }

    fn block_size(&self) -> u32 {
        self.state.lock().binding().map_or(512, |b| b.block_size)
    }

    /// Get information about the loop device.
    pub fn get_info(&self) -> VfsResult<loop_info> {
        let state = self.state.lock();
        let binding = state.binding()?;
        let mut res: loop_info = unsafe { core::mem::zeroed() };
        res.lo_number = self.number as _;
        res.lo_inode = binding.file.location().inode() as _;
        res.lo_offset = binding
            .offset
            .try_into()
            .map_err(|_| VfsError::ValueOverflow)?;
        res.lo_rdevice = self.dev_id.0 as _;
        res.lo_flags = binding.flags as _;
        let name = &binding.file_name;
        for (i, &c) in name.iter().enumerate() {
            if i < 64 {
                res.lo_name[i] = c as _;
            }
            if c == 0 {
                break;
            }
        }
        Ok(res)
    }

    /// Get information about the loop device (64-bit variant).
    pub fn get_info64(&self) -> VfsResult<loop_info64> {
        let state = self.state.lock();
        let binding = state.binding()?;
        let mut res: loop_info64 = unsafe { core::mem::zeroed() };
        res.lo_number = self.number as _;
        res.lo_inode = binding.file.location().inode() as _;
        res.lo_offset = binding
            .offset
            .try_into()
            .map_err(|_| VfsError::ValueOverflow)?;
        res.lo_rdevice = self.dev_id.0 as _;
        res.lo_sizelimit = binding.limit;
        res.lo_file_name = binding.file_name;
        res.lo_flags = binding.flags;
        Ok(res)
    }

    /// Clone the underlying file of the loop device.
    pub fn clone_file(&self) -> VfsResult<FileBackend> {
        Ok(self.state.lock().binding()?.file.clone())
    }
}

impl DeviceOps for LoopDevice {
    fn len(&self) -> VfsResult<u64> {
        Ok(self.state.lock().binding()?.capacity)
    }

    fn sync(&self, data_only: bool) -> VfsResult<()> {
        let _request = LoopRequest::begin(self.number, 2);
        self.clone_file()?.sync(data_only)?;
        STATS[self.number as usize]
            .flushes
            .fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> VfsResult<usize> {
        let _request = LoopRequest::begin(self.number, 0);
        let (file, start, len, owner) = self.state.lock().binding()?.window(offset, buf.len());
        if len == 0 {
            return Ok(0);
        }
        let n = backing_io(owner, || file.read_at(&mut buf[..len], start))?;
        let stats = &STATS[self.number as usize];
        stats.reads.fetch_add(1, Ordering::Relaxed);
        stats
            .sectors_read
            .fetch_add(n.div_ceil(512) as u64, Ordering::Relaxed);
        Ok(n)
    }

    fn write_at(&self, buf: &[u8], offset: u64) -> VfsResult<usize> {
        let _request = LoopRequest::begin(self.number, 1);
        let (file, start, len, owner) = {
            let state = self.state.lock();
            let binding = state.binding()?;
            if binding.flags & LO_FLAGS_READ_ONLY as u32 != 0 {
                return Err(VfsError::ReadOnlyFilesystem);
            }
            binding.window(offset, buf.len())
        };
        if len == 0 && !buf.is_empty() {
            return Err(VfsError::StorageFull);
        }
        let n = backing_io(owner, || file.write_at(&buf[..len], start))?;
        let stats = &STATS[self.number as usize];
        stats.writes.fetch_add(1, Ordering::Relaxed);
        stats
            .sectors_written
            .fetch_add(n.div_ceil(512) as u64, Ordering::Relaxed);
        Ok(n)
    }

    fn open(&self, exclusive: bool) -> VfsResult<()> {
        let mut state = self.state.lock();
        if state.exclusive {
            return Err(VfsError::ResourceBusy);
        }
        state.openers = state.openers.checked_add(1).ok_or(VfsError::ResourceBusy)?;
        state.exclusive |= exclusive;
        Ok(())
    }

    fn close(&self, exclusive: bool) {
        let released = {
            let mut state = self.state.lock();
            // Each successful device open owns exactly one final close.
            assert!(state.openers > 0);
            state.openers -= 1;
            if exclusive {
                state.exclusive = false;
            }
            if state.openers == 0
                && state
                    .binding
                    .as_ref()
                    .is_some_and(|binding| binding.flags & LO_FLAGS_AUTOCLEAR as u32 != 0)
            {
                state.binding.take()
            } else {
                None
            }
        };
        // Backing file destruction may enter another filesystem.
        drop(released);
    }

    fn ioctl(&self, current: &crate::task::UserTaskRef, cmd: u32, arg: usize) -> VfsResult<usize> {
        match cmd {
            LOOP_SET_FD => {
                let fd = arg as i32;
                if fd < 0 {
                    return Err(VfsError::BadFileDescriptor);
                }
                let f = get_file_like(fd)?;
                let Some(file) = f.downcast_ref::<crate::file::File>() else {
                    return Err(VfsError::InvalidInput);
                };
                // All fields are integer scalars or byte arrays.
                let info: loop_info64 = unsafe { core::mem::zeroed() };
                self.bind(file, &info, 0)?;
            }
            LOOP_CHANGE_FD => {
                if !self.is_read_only()? {
                    return Err(VfsError::InvalidInput);
                }
                let f = get_file_like(arg as i32)?;
                let file = f
                    .downcast_ref::<crate::file::File>()
                    .ok_or(VfsError::InvalidInput)?;
                let backend = Self::backing(file)?;
                let len = backend.len()?;
                let mut state = self.state.lock();
                let b = state.binding_mut()?;
                if b.flags & LO_FLAGS_READ_ONLY as u32 == 0
                    || capacity(len, b.offset, b.limit)? != b.capacity
                {
                    return Err(VfsError::InvalidInput);
                }
                b.readonly_file = true;
                let old = core::mem::replace(&mut b.file, backend);
                drop(state);
                drop(old);
            }
            LOOP_SET_CAPACITY => {
                let mut state = self.state.lock();
                let b = state.binding_mut()?;
                b.capacity = capacity(b.file.len()?, b.offset, b.limit)?;
            }
            LOOP_SET_BLOCK_SIZE => {
                let mut state = self.state.lock();
                let b = state.binding_mut()?;
                b.block_size = block_size(u32::try_from(arg).map_err(|_| VfsError::InvalidInput)?)?;
            }
            LOOP_CLR_FD => {
                let mut state = self.state.lock();
                if state.openers > 1 {
                    let binding = state.binding_mut()?;
                    let deferred = binding.flags & LO_FLAGS_AUTOCLEAR as u32 != 0;
                    binding.flags |= LO_FLAGS_AUTOCLEAR as u32;
                    drop(state);
                    // A clean, closed file may still pin the filesystem's
                    // device lease after unmount. Give those caches one
                    // chance to retire when detach first becomes pending.
                    // Pruning can re-enter close, so hold no loop lock.
                    // Live openers still defer detach until the last close.
                    if !deferred {
                        #[cfg(feature = "ext4")]
                        ax_fs_ng::file::prune_cached_files();
                    }
                } else {
                    // Allow immediate reconfiguration via the same open fd.
                    let old = state
                        .binding
                        .take()
                        .ok_or(VfsError::NoSuchDeviceOrAddress)?;
                    drop(state);
                    drop(old);
                }
            }
            LOOP_GET_STATUS => {
                write_loop_info(current, arg as *mut loop_info, self.get_info()?)?;
            }
            LOOP_SET_STATUS => {
                // `loop_info` is a C ioctl payload copied from the guest ABI.
                let info = unsafe {
                    (arg as *const loop_info)
                        .vm_read_uninit(current)
                        .map_err(vm_error_to_vfs)?
                        .assume_init()
                };
                let mut state = self.state.lock();
                let binding = state.binding_mut()?;
                if info.lo_encrypt_type != 0 {
                    return Err(VfsError::InvalidInput);
                }
                binding.update(
                    info.lo_flags as u32,
                    info.lo_offset as u64,
                    0,
                    info.lo_name.map(|c| c as u8),
                )?;
            }
            LOOP_GET_STATUS64 => {
                write_loop_info64(current, arg as *mut loop_info64, self.get_info64()?)?;
            }
            LOOP_SET_STATUS64 => {
                // `loop_info64` is a C ioctl payload copied from the guest ABI.
                let info = unsafe {
                    (arg as *const loop_info64)
                        .vm_read_uninit(current)
                        .map_err(vm_error_to_vfs)?
                        .assume_init()
                };
                let mut state = self.state.lock();
                let binding = state.binding_mut()?;
                if info.lo_encrypt_type != 0 {
                    return Err(VfsError::InvalidInput);
                }
                binding.update(
                    info.lo_flags,
                    info.lo_offset,
                    info.lo_sizelimit,
                    info.lo_file_name,
                )?;
            }
            LOOP_CONFIGURE => {
                // `loop_config` is a C ioctl payload copied from the guest ABI.
                let cfg = unsafe {
                    (arg as *const loop_config)
                        .vm_read_uninit(current)
                        .map_err(vm_error_to_vfs)?
                        .assume_init()
                };
                let fd = cfg.fd as i32;
                if fd < 0 {
                    return Err(VfsError::BadFileDescriptor);
                }
                let f = get_file_like(fd)?;
                let Some(file) = f.downcast_ref::<crate::file::File>() else {
                    return Err(VfsError::InvalidInput);
                };
                self.bind(file, &cfg.info, cfg.block_size)?;
            }
            BLKGETSIZE | BLKGETSIZE64 => {
                let sectors = self.len()? / 512;
                if cmd == BLKGETSIZE {
                    (arg as *mut usize)
                        .vm_write(current, sectors as _)
                        .map_err(vm_error_to_vfs)?;
                } else {
                    (arg as *mut u64)
                        .vm_write(current, sectors * 512)
                        .map_err(vm_error_to_vfs)?;
                }
            }
            BLKSSZGET => {
                (arg as *mut u32)
                    .vm_write(current, self.block_size())
                    .map_err(vm_error_to_vfs)?;
            }
            #[cfg(any(
                target_arch = "riscv64",
                target_arch = "aarch64",
                target_arch = "loongarch64"
            ))]
            linux_raw_sys::ioctl::BLKPBSZGET => {
                (arg as *mut u32)
                    .vm_write(current, self.block_size())
                    .map_err(vm_error_to_vfs)?;
            }
            BLKROGET => {
                (arg as *mut u32)
                    .vm_write(current, self.is_read_only()? as u32)
                    .map_err(vm_error_to_vfs)?;
            }
            BLKROSET => {
                let ro = (arg as *const u32)
                    .vm_read(current)
                    .map_err(vm_error_to_vfs)?;
                if ro != 0 && ro != 1 {
                    return Err(VfsError::InvalidInput);
                }
                let mut state = self.state.lock();
                let binding = state.binding_mut()?;
                let mut flags = binding.flags;
                if ro != 0 {
                    flags |= LO_FLAGS_READ_ONLY as u32;
                } else {
                    if binding.readonly_file {
                        return Err(VfsError::OperationNotPermitted);
                    }
                    flags &= !(LO_FLAGS_READ_ONLY as u32);
                }
                binding.flags = flags;
            }
            BLKRAGET => {
                (arg as *mut u32)
                    .vm_write(current, self.ra.load(Ordering::Relaxed))
                    .map_err(vm_error_to_vfs)?;
            }
            BLKRASET => {
                self.ra.store(
                    (arg as *const u32)
                        .vm_read(current)
                        .map_err(vm_error_to_vfs)? as _,
                    Ordering::Relaxed,
                );
            }
            BLKRRPART => {
                // loop device has no physical partition table; no-op
            }
            BLKPG => {
                // partition manipulation not supported on loop devices
                return Err(VfsError::NotATty);
            }
            BLKFLSBUF => {
                self.clone_file()?.sync(true)?;
            }
            BLKIOMIN => {
                // minimum I/O size
                (arg as *mut u32)
                    .vm_write(current, self.block_size())
                    .map_err(vm_error_to_vfs)?;
            }
            BLKIOOPT => {
                // optimal I/O size
                (arg as *mut u32)
                    .vm_write(current, self.block_size())
                    .map_err(vm_error_to_vfs)?;
            }
            // HDIO_GETGEO: virtual CHS geometry for fdisk
            HDIO_GETGEO => {
                let size = self.len()?;
                // hd_geometry: { u8 heads, u8 sectors, u16 cylinders, unsigned long start }
                // On 64-bit targets unsigned long is 8 bytes.
                let heads: u8 = 64;
                let sectors: u8 = 32;
                let cyl = if size > 0 {
                    (size / (heads as u64 * sectors as u64 * 512)) as u16
                } else {
                    0
                };
                #[repr(C)]
                #[derive(Clone, Copy, bytemuck::AnyBitPattern, bytemuck::NoUninit)]
                struct HdGeometry {
                    heads: u8,
                    sectors: u8,
                    cylinders: u16,
                    _padding: u32,
                    start: u64,
                }
                let geo = HdGeometry {
                    heads,
                    sectors,
                    cylinders: cyl,
                    _padding: 0,
                    start: 0,
                };
                (arg as *mut HdGeometry)
                    .vm_write(current, geo)
                    .map_err(vm_error_to_vfs)?;
            }
            _ => {
                warn!("unknown ioctl for loop device: {cmd}");
                return Err(VfsError::NotATty);
            }
        }
        Ok(0)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn mmap(&self, _offset: u64, _length: u64) -> DeviceMmap {
        let state = self.state.lock();
        if let Ok(b) = state.binding()
            && b.offset == 0
            && b.limit == 0
            && b.flags & LO_FLAGS_READ_ONLY as u32 == 0
            && let FileBackend::Cached(cache) = &b.file
            && cache.len() == b.capacity
        {
            return DeviceMmap::Cache(cache.clone());
        }
        DeviceMmap::None
    }

    fn flags(&self) -> NodeFlags {
        NodeFlags::NON_CACHEABLE
    }
}

fn write_loop_info(
    current: &crate::task::UserTaskRef,
    user: *mut loop_info,
    info: loop_info,
) -> VfsResult<()> {
    let user = UserPtr::from(user);
    user.write_field(current, offset_of!(loop_info, lo_number), info.lo_number)?;
    user.write_field(current, offset_of!(loop_info, lo_device), info.lo_device)?;
    user.write_field(current, offset_of!(loop_info, lo_inode), info.lo_inode)?;
    user.write_field(current, offset_of!(loop_info, lo_rdevice), info.lo_rdevice)?;
    user.write_field(current, offset_of!(loop_info, lo_offset), info.lo_offset)?;
    user.write_field(
        current,
        offset_of!(loop_info, lo_encrypt_type),
        info.lo_encrypt_type,
    )?;
    user.write_field(
        current,
        offset_of!(loop_info, lo_encrypt_key_size),
        info.lo_encrypt_key_size,
    )?;
    user.write_field(current, offset_of!(loop_info, lo_flags), info.lo_flags)?;
    user.write_field(current, offset_of!(loop_info, lo_name), info.lo_name)?;
    user.write_field(
        current,
        offset_of!(loop_info, lo_encrypt_key),
        info.lo_encrypt_key,
    )?;
    user.write_field(current, offset_of!(loop_info, lo_init), info.lo_init)?;
    Ok(user.write_field(current, offset_of!(loop_info, reserved), info.reserved)?)
}

fn write_loop_info64(
    current: &crate::task::UserTaskRef,
    user: *mut loop_info64,
    info: loop_info64,
) -> VfsResult<()> {
    let user = UserPtr::from(user);
    user.write_field(current, offset_of!(loop_info64, lo_device), info.lo_device)?;
    user.write_field(current, offset_of!(loop_info64, lo_inode), info.lo_inode)?;
    user.write_field(
        current,
        offset_of!(loop_info64, lo_rdevice),
        info.lo_rdevice,
    )?;
    user.write_field(current, offset_of!(loop_info64, lo_offset), info.lo_offset)?;
    user.write_field(
        current,
        offset_of!(loop_info64, lo_sizelimit),
        info.lo_sizelimit,
    )?;
    user.write_field(current, offset_of!(loop_info64, lo_number), info.lo_number)?;
    user.write_field(
        current,
        offset_of!(loop_info64, lo_encrypt_type),
        info.lo_encrypt_type,
    )?;
    user.write_field(
        current,
        offset_of!(loop_info64, lo_encrypt_key_size),
        info.lo_encrypt_key_size,
    )?;
    user.write_field(current, offset_of!(loop_info64, lo_flags), info.lo_flags)?;
    user.write_field(
        current,
        offset_of!(loop_info64, lo_file_name),
        info.lo_file_name,
    )?;
    user.write_field(
        current,
        offset_of!(loop_info64, lo_crypt_name),
        info.lo_crypt_name,
    )?;
    user.write_field(
        current,
        offset_of!(loop_info64, lo_encrypt_key),
        info.lo_encrypt_key,
    )?;
    Ok(user.write_field(current, offset_of!(loop_info64, lo_init), info.lo_init)?)
}
