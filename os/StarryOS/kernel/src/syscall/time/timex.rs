//! Linux 64-bit timex ABI. Only the realtime clock is adjustable.
//! Phase and frequency changes are applied by the platform wall clock.
use ax_runtime::hal::time::{
    adjust_wall_phase, adjust_wall_time, pending_wall_adjustment, pending_wall_phase, wall_time,
};
use bytemuck::{Pod, Zeroable};
use linux_raw_sys::general::{CLOCK_REALTIME, CLOCK_TAI};

use crate::{StarryError, StarryResult, mm::UserPtr, sync::Mutex, task::UserTaskRef};

const ADJ_OFFSET: u32 = 1;
const ADJ_FREQUENCY: u32 = 2;
const ADJ_MAXERROR: u32 = 4;
const ADJ_ESTERROR: u32 = 8;
const ADJ_STATUS: u32 = 16;
const ADJ_TIMECONST: u32 = 32;
const ADJ_TAI: u32 = 128;
const ADJ_SETOFFSET: u32 = 256;
const ADJ_MICRO: u32 = 0x1000;
const ADJ_NANO: u32 = 0x2000;
const ADJ_TICK: u32 = 0x4000;
const ADJ_OFFSET_SINGLESHOT: u32 = 0x8001;
const ADJ_OFFSET_SS_READ: u32 = 0xa001;
const STA_UNSYNC: i32 = 0x40;
const STA_NANO: i32 = 0x2000;
const MAX_FREQ: i64 = 500 << 16;
const TICK_US: i64 = 10_000;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct Timex {
    modes: u32,
    pad: u32,
    offset: i64,
    freq: i64,
    maxerror: i64,
    esterror: i64,
    status: i32,
    pad2: u32,
    constant: i64,
    precision: i64,
    tolerance: i64,
    sec: i64,
    fraction: i64,
    tick: i64,
    ppsfreq: i64,
    jitter: i64,
    shift: i32,
    pad3: u32,
    stabil: i64,
    jitcnt: i64,
    calcnt: i64,
    errcnt: i64,
    stbcnt: i64,
    tai: i32,
    reserved: [u32; 11],
}
const _: () = assert!(size_of::<Timex>() == 208);

#[derive(Clone, Copy)]
struct Discipline {
    freq: i64,
    tick: i64,
    status: i32,
    constant: i64,
    maxerror: i64,
    esterror: i64,
    tai: i32,
}

const INITIAL: Discipline = Discipline {
    freq: 0,
    tick: TICK_US,
    status: STA_UNSYNC,
    constant: 2,
    maxerror: 16_000_000,
    esterror: 16_000_000,
    tai: 0,
};
static CLOCK: Mutex<Discipline> = Mutex::new(INITIAL);

pub(super) fn tai_time() -> core::time::Duration {
    let seconds = CLOCK.lock().tai as u64;
    wall_time().saturating_add(core::time::Duration::from_secs(seconds))
}

fn offset_ns(tx: &Timex) -> StarryResult<i64> {
    let unit = if tx.modes & ADJ_NANO != 0 { 1 } else { 1000 };
    if !(0..1_000_000_000 / unit).contains(&tx.fraction) {
        return Err(StarryError::InvalidInput);
    }
    tx.sec
        .checked_mul(1_000_000_000)
        .and_then(|sec| sec.checked_add(tx.fraction * unit))
        .ok_or(StarryError::InvalidInput)
}

impl Discipline {
    fn apply(&mut self, tx: &Timex) -> StarryResult<i64> {
        let modes = tx.modes;
        if modes == 0 {
            return Ok(pending_wall_phase());
        }
        if modes == ADJ_OFFSET_SS_READ {
            return Ok(pending_wall_adjustment());
        }
        let mut next = *self;
        let mut step = 0;
        let mut phase = None;
        if modes == ADJ_OFFSET_SINGLESHOT {
            phase = Some(
                tx.offset
                    .checked_mul(1000)
                    .ok_or(StarryError::InvalidInput)?,
            );
        } else {
            if modes & ADJ_TICK != 0 {
                if !(9000..=11000).contains(&tx.tick) {
                    return Err(StarryError::InvalidInput);
                }
                next.tick = tx.tick;
            }
            if modes & ADJ_FREQUENCY != 0 {
                next.freq = tx.freq.clamp(-MAX_FREQ, MAX_FREQ);
            }
            if modes & ADJ_MAXERROR != 0 {
                next.maxerror = tx.maxerror;
            }
            if modes & ADJ_ESTERROR != 0 {
                next.esterror = tx.esterror;
            }
            if modes & ADJ_STATUS != 0 {
                next.status = (next.status & !0xff) | (tx.status & 0xff);
            }
            if modes & ADJ_NANO != 0 {
                next.status |= STA_NANO;
            }
            if modes & ADJ_MICRO != 0 {
                next.status &= !STA_NANO;
            }
            if modes & ADJ_TIMECONST != 0 {
                let bias = if next.status & STA_NANO != 0 { 0 } else { 4 };
                next.constant = tx.constant.saturating_add(bias).clamp(0, 10);
            }
            if modes & ADJ_TAI != 0 && (1..=100_000).contains(&tx.constant) {
                next.tai = tx.constant as i32;
            }
            if modes & ADJ_SETOFFSET != 0 {
                step = offset_ns(tx)?;
                let adjusted = wall_time().as_nanos() as i128 + step as i128;
                if adjusted >= super::TIME_SETTOD_SEC_MAX as i128 * 1_000_000_000 {
                    return Err(StarryError::InvalidInput);
                }
            }
            if modes & ADJ_OFFSET != 0 {
                let ns = if next.status & STA_NANO != 0 {
                    tx.offset
                } else {
                    tx.offset.saturating_mul(1000)
                };
                phase = Some(ns.clamp(-500_000_000, 500_000_000));
            }
        }
        let ppb = (next.tick - TICK_US) * 100_000 + next.freq * 1000 / 65536;
        let offset = if modes == ADJ_OFFSET_SINGLESHOT {
            adjust_wall_time(ppb, step, phase).map_err(|_| StarryError::InvalidInput)?
        } else {
            adjust_wall_phase(ppb, step, phase).map_err(|_| StarryError::InvalidInput)?;
            pending_wall_phase()
        };
        *self = next;
        Ok(offset)
    }
}

pub fn sys_clock_adjtime(
    current: &UserTaskRef,
    clock_id: i32,
    ptr: *mut u8,
) -> StarryResult<isize> {
    let user = UserPtr::from(ptr.cast::<Timex>());
    let input = user.read(current)?;
    if clock_id as u32 != CLOCK_REALTIME {
        return Err(if (1..=CLOCK_TAI).contains(&(clock_id as u32)) {
            StarryError::OperationNotSupported
        } else {
            StarryError::InvalidInput
        });
    }
    let modes = input.modes;
    if modes & 0x8000 != 0 && !matches!(modes, ADJ_OFFSET_SINGLESHOT | ADJ_OFFSET_SS_READ) {
        return Err(StarryError::InvalidInput);
    }
    if !matches!(modes, 0 | ADJ_OFFSET_SS_READ) && !current.as_thread().cred().has_cap_sys_time() {
        return Err(StarryError::OperationNotPermitted);
    }
    let (state, offset_ns) = {
        let mut state = CLOCK.lock();
        let offset_ns = state.apply(&input)?;
        (*state, offset_ns)
    };
    if modes & ADJ_SETOFFSET != 0 {
        super::notify_clock_step();
    }
    let now = wall_time();
    let unit = if state.status & STA_NANO != 0 {
        1
    } else {
        1000
    };
    let offset = if modes & 0x8000 != 0 {
        offset_ns / 1000
    } else {
        offset_ns / unit
    };
    user.write(
        current,
        Timex {
            modes,
            offset,
            freq: state.freq,
            maxerror: state.maxerror,
            esterror: state.esterror,
            status: state.status,
            constant: state.constant,
            precision: 1,
            tolerance: MAX_FREQ,
            sec: now.as_secs() as i64,
            fraction: i64::from(now.subsec_nanos()) / unit,
            tick: state.tick,
            tai: state.tai,
            ..Default::default()
        },
    )?;
    Ok(if state.status & STA_UNSYNC != 0 { 5 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn step_validates_fraction_in_selected_units() {
        let mut tx = Timex {
            sec: -1,
            fraction: 999_999,
            ..Default::default()
        };
        assert_eq!(offset_ns(&tx).unwrap(), -1000);
        tx.fraction += 1;
        assert!(offset_ns(&tx).is_err());
        tx.modes = ADJ_NANO;
        assert_eq!(offset_ns(&tx).unwrap(), -999_000_000);
        tx.fraction = -1;
        assert!(offset_ns(&tx).is_err());
    }
}
