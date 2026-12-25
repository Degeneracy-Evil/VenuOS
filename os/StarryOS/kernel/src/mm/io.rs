use alloc::vec::Vec;
use core::mem::{self, MaybeUninit};

use ax_io::{IoError, IoResult, prelude::*};
use ax_memory_addr::PAGE_SIZE_4K;
use bytemuck::{AnyBitPattern, NoUninit};
use starry_vm::VmError;

use super::{vm_read_slice, vm_write_slice};
use crate::{StarryError, StarryResult, task::UserTaskRef};

#[repr(C)]
#[derive(Debug, Copy, Clone, AnyBitPattern, NoUninit)]
pub struct IoVec {
    pub iov_base: *mut u8,
    pub iov_len: isize,
}

pub struct IoVectorBuf<'task> {
    task: &'task UserTaskRef,
    iovs: Vec<IoVec>,
    len: usize,
}

impl<'task> IoVectorBuf<'task> {
    pub fn new(task: &'task UserTaskRef, iovs: *const IoVec, iovcnt: usize) -> StarryResult<Self> {
        Self::new_with_len_validator(task, iovs, iovcnt, |_| Ok(()))
    }

    /// Imports one stable descriptor snapshot. Descriptor-specific length
    /// checks run before payload address checks, as required by eventfd writes.
    pub(crate) fn new_with_len_validator(
        task: &'task UserTaskRef,
        iovs: *const IoVec,
        iovcnt: usize,
        validate_len: impl FnOnce(usize) -> StarryResult,
    ) -> StarryResult<Self> {
        if iovcnt > 1024 {
            return Err(StarryError::InvalidInput);
        }
        let mut owned_iovs = Vec::new();
        owned_iovs
            .try_reserve_exact(iovcnt)
            .map_err(|_| StarryError::NoMemory)?;
        // Import through the next page boundary. Validate each group
        // before touching another page so an invalid length still wins
        // over a fault in later descriptors. An unaligned descriptor
        // straddling the boundary must be read on its own.
        let mut len = 0usize;
        while owned_iovs.len() < iovcnt {
            let first = owned_iovs.len();
            let base = iovs.wrapping_add(first);
            let bytes = PAGE_SIZE_4K - (base.addr() & (PAGE_SIZE_4K - 1));
            let count = (bytes / size_of::<IoVec>()).max(1).min(iovcnt - first);
            vm_read_slice(task, base, &mut owned_iovs.spare_capacity_mut()[..count])?;
            // SAFETY: the whole prefix was copied successfully into reserved
            // storage. IoVec accepts every bit pattern, including unaligned
            // user pointers. None of the pointers are dereferenced here.
            unsafe { owned_iovs.set_len(first + count) };
            for iov in &owned_iovs[first..] {
                if iov.iov_len < 0 {
                    return Err(StarryError::InvalidInput);
                }
                len = len
                    .checked_add(iov.iov_len as usize)
                    .filter(|len| *len <= isize::MAX as usize)
                    .ok_or(StarryError::InvalidInput)?;
            }
        }
        validate_len(len)?;
        let aspace_pin = task.as_thread().proc_data.pin_aspace()?;
        let task_size = aspace_pin.lock().end().as_usize();
        for iov in &owned_iovs {
            if iov.iov_len > 0 {
                validate_iovec_address_range(
                    iov.iov_base as usize,
                    iov.iov_len as usize,
                    task_size,
                )?;
            }
        }
        // Adjacent segments of the same page share access permissions.
        // Never join across a page boundary, a hole, or an overlap: later
        // segments may fault independently or alias the destination.
        owned_iovs.retain(|iov| iov.iov_len != 0);
        owned_iovs.dedup_by(|next, prev| {
            let start = prev.iov_base.addr();
            let size = prev.iov_len as usize + next.iov_len as usize;
            if start + prev.iov_len as usize == next.iov_base.addr()
                && size <= PAGE_SIZE_4K - (start & (PAGE_SIZE_4K - 1))
            {
                prev.iov_len = size as isize;
                true
            } else {
                false
            }
        });
        Ok(Self {
            task,
            iovs: owned_iovs,
            len,
        })
    }

    pub(crate) const fn byte_len(&self) -> usize {
        self.len
    }

    /// Faults the captured source ranges before allocating their owned copy.
    /// Subsequent copy-in still revalidates accesses; no user reference escapes.
    pub(crate) fn prepare_read(&self) -> StarryResult {
        for iov in &self.iovs {
            if iov.iov_len != 0 {
                super::prepare_user_read(self.task, iov.iov_base as usize, iov.iov_len as usize)?;
            }
        }
        Ok(())
    }

    pub fn into_io(self) -> IoVectorBufIo<'task> {
        IoVectorBufIo {
            inner: self,
            start: 0,
            offset: 0,
        }
    }
}

fn validate_iovec_address_range(start: usize, len: usize, task_size: usize) -> StarryResult<()> {
    // Linux import_iovec() performs access_ok(), which rejects addresses past
    // the user limit but does not require the pages to be mapped. Page faults
    // are therefore reported only if the file operation reaches this segment.
    if start < task_size && len <= task_size - start {
        Ok(())
    } else {
        Err(StarryError::BadAddress)
    }
}

pub struct IoVectorBufIo<'task> {
    inner: IoVectorBuf<'task>,
    start: usize,
    offset: usize,
}

impl IoVectorBufIo<'_> {
    fn skip_empty(&mut self) -> IoResult<()> {
        while self.start < self.inner.iovs.len() {
            let iov = self.inner.iovs[self.start];
            if iov.iov_len as usize > self.offset {
                break;
            }
            self.offset = 0;
            self.start += 1;
        }
        Ok(())
    }
}

impl Read for IoVectorBufIo<'_> {
    fn read(&mut self, buf: &mut [u8]) -> IoResult<usize> {
        let mut count = 0;
        loop {
            self.skip_empty()?;
            if self.start >= self.inner.iovs.len() {
                break;
            }
            let iov = self.inner.iovs[self.start];
            let len = (iov.iov_len as usize - self.offset).min(buf.len() - count);
            if len == 0 {
                break;
            }
            vm_read_slice(
                self.inner.task,
                iov.iov_base.wrapping_add(self.offset),
                unsafe {
                    mem::transmute::<&mut [u8], &mut [MaybeUninit<u8>]>(
                        &mut buf[count..count + len],
                    )
                },
            )
            .map_err(vm_error_to_io_error)?;
            self.offset += len;
            self.inner.len -= len;
            count += len;
        }
        Ok(count)
    }
}

impl Write for IoVectorBufIo<'_> {
    fn write(&mut self, buf: &[u8]) -> IoResult<usize> {
        let mut count = 0;
        loop {
            self.skip_empty()?;
            if self.start >= self.inner.iovs.len() {
                break;
            }
            let iov = self.inner.iovs[self.start];
            let len = (iov.iov_len as usize - self.offset).min(buf.len() - count);
            if len == 0 {
                break;
            }
            vm_write_slice(
                self.inner.task,
                iov.iov_base.wrapping_add(self.offset),
                &buf[count..count + len],
            )
            .map_err(vm_error_to_io_error)?;
            self.offset += len;
            self.inner.len -= len;
            count += len;
        }
        Ok(count)
    }

    fn flush(&mut self) -> IoResult {
        Ok(())
    }
}

pub(super) fn vm_error_to_io_error(error: VmError) -> IoError {
    match error {
        VmError::BadAddress | VmError::AccessDenied => IoError::BadAddress,
        VmError::TooLong => IoError::NameTooLong,
    }
}

impl IoBuf for IoVectorBufIo<'_> {
    fn remaining(&self) -> usize {
        self.inner.len
    }
}

impl IoBufMut for IoVectorBufIo<'_> {
    fn remaining_mut(&self) -> usize {
        self.inner.len
    }
}

#[cfg(all(test, not(axtest)))]
mod tests {
    use super::*;

    #[test]
    fn vm_length_error_remains_name_too_long() {
        assert_eq!(vm_error_to_io_error(VmError::TooLong), IoError::NameTooLong);
    }
}
