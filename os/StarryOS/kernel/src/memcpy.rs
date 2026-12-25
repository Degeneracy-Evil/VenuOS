//! Freestanding copy for RISC-V and LoongArch. Page-table and
//! fault transactions move many aligned records of a few hundred bytes.
use core::mem::{MaybeUninit, size_of};

/// Copy one aligned run. Scalars are MaybeUninit so copies of structure
/// padding never require initialized integer values.
///
/// # Safety
/// The caller provides non-overlapping storage and aligns both
/// pointers to T. The byte length bounds every access.
#[inline(always)]
unsafe fn run<T: Copy>(dst: *mut u8, src: *const u8, len: usize) -> usize {
    let count = len / size_of::<T>();
    let dst = dst.cast::<MaybeUninit<T>>();
    let src = src.cast::<MaybeUninit<T>>();
    let mut i = 0;
    while count - i >= 8 {
        for j in 0..8 {
            // SAFETY: this whole block is within count on both sides.
            unsafe { dst.add(i + j).write(src.add(i + j).read()) };
        }
        i += 8;
    }
    while i < count {
        // SAFETY: the remaining elements are within count.
        unsafe { dst.add(i).write(src.add(i).read()) };
        i += 1;
    }
    count * size_of::<T>()
}

/// # Safety
/// For nonempty copies, the source and destination must designate disjoint
/// ranges of ordinary memory readable and writable respectively for len
/// bytes. The byte path also handles early boot without unaligned accesses.
#[cfg_attr(target_os = "none", unsafe(no_mangle))]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, len: usize) -> *mut u8 {
    if len == 0 {
        return dst;
    }
    let mask = size_of::<usize>() - 1;
    // SAFETY: an equal residue permits aligning both sides by advancing the
    // same number of bytes. Each run consumes at most the remaining length.
    unsafe {
        let mut copied = 0;
        if (dst.addr() ^ src.addr()) & mask == 0 && len >= size_of::<usize>() {
            let prefix = dst.addr().wrapping_neg() & mask;
            for i in 0..prefix {
                dst.cast::<MaybeUninit<u8>>()
                    .add(i)
                    .write(src.cast::<MaybeUninit<u8>>().add(i).read());
            }
            copied = prefix + run::<usize>(dst.add(prefix), src.add(prefix), len - prefix);
        }
        // Nested records frequently differ by a 32-bit tag or padding.
        // A whole byte loop is expensive on strict-alignment targets.
        if len - copied >= 4 && (dst.addr() | src.addr() | copied) & 3 == 0 {
            copied += run::<u32>(dst.add(copied), src.add(copied), len - copied);
        }
        if copied < len {
            run::<u8>(dst.add(copied), src.add(copied), len - copied);
        }
    }
    dst
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg_attr(axtest, axtest::axtest)]
    #[cfg_attr(not(axtest), test)]
    fn copy_all_residues_and_tails() {
        let copy = core::hint::black_box(
            memcpy as unsafe extern "C" fn(*mut u8, *const u8, usize) -> *mut u8,
        );
        // SAFETY: the zero-length call touches neither pointer.
        assert!(unsafe { copy(core::ptr::null_mut(), core::ptr::null(), 0) }.is_null());
        let mut src = [0u8; 4112];
        for (i, v) in src.iter_mut().enumerate() {
            *v = (i % 251) as u8;
        }
        for n in (0..=80).chain([127, 128, 129, 387, 388, 399, 560, 4095, 4096]) {
            for s in 0..8 {
                for d in 1..=8 {
                    let mut dst = [0xFE; 4112];
                    // SAFETY: the offsets and length fit both separate arrays.
                    unsafe {
                        let p = dst.as_mut_ptr().add(d);
                        assert_eq!(copy(p, src.as_ptr().add(s), n), p);
                    }
                    assert_eq!(&dst[d..d + n], &src[s..s + n]);
                    assert!(dst[..d].iter().chain(&dst[d + n..]).all(|b| *b == 0xFE));
                }
            }
        }
    }
}
