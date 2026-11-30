//! Bounded successful read-cache publications for fault-around replay.
use alloc::string::String;
use core::fmt::Write;

use ax_sync::RawSpinLock;

use super::{ACTIVE, DEADLINE, SHARDS, Timer};

pub const WINDOW_PAGES: usize = 16;
const CAPACITY: usize = 8192;
static RECORDS: [RawSpinLock<Records>; SHARDS] =
    [const { RawSpinLock::new(Records::new()) }; SHARDS];

#[derive(Clone, Copy)]
struct Row {
    timestamp: u64,
    space: u64,
    mapping: u64,
    address: u64,
    page: u32,
    missing: u16,
    cached: u16,
}

struct Records {
    rows: [Row; CAPACITY],
    length: usize,
    dropped: u64,
}

impl Records {
    const fn new() -> Self {
        Self {
            rows: [Row {
                timestamp: 0,
                space: 0,
                mapping: 0,
                address: 0,
                page: 0,
                missing: 0,
                cached: 0,
            }; CAPACITY],
            length: 0,
            dropped: 0,
        }
    }
}

/// Snapshot under the existing MM mutex. Bits refer to an aligned 64 KiB VA block.
/// Missing neighbours must belong to the same readable VMA as the fault.
pub struct FaultAround {
    timer: Timer,
    space: u64,
    mapping: u64,
    address: u64,
    missing: u16,
}

impl FaultAround {
    pub fn start(space: u64, mapping: u64, address: u64, missing: u16) -> Option<Self> {
        Some(Self {
            timer: Timer::start()?,
            space,
            mapping,
            address,
            missing,
        })
    }

    pub const fn missing(&self) -> u16 {
        self.missing
    }

    pub const fn slot(&self) -> u32 {
        ((self.address / 4096) % WINDOW_PAGES as u64) as u32
    }

    /// Excludes partial pages beyond the backend's readable file interval.
    pub fn retain_file_range(&mut self, page: u32, start: u64, end: Option<u64>) {
        for bit in 0..WINDOW_PAGES as u32 {
            let complete = page
                .checked_add(bit)
                .and_then(|n| n.checked_sub(self.slot()))
                .is_some_and(|n| {
                    let offset = u64::from(n) * 4096;
                    offset >= start && end.is_none_or(|limit| offset + 4096 <= limit)
                });
            if !complete {
                self.missing &= !(1 << bit);
            }
        }
    }

    /// Called after cache exclusion ends, while MM exclusion still orders publications.
    /// Only successful PTE installations for the selected device/inode are recorded.
    pub fn finish(self, page: u32, cached: u16) {
        let timestamp = (self.timer.clock)();
        let mut records = RECORDS[self.space as usize % SHARDS].lock_irqsave();
        if ACTIVE.load(core::sync::atomic::Ordering::Acquire) != self.timer.generation
            || timestamp > DEADLINE.load(core::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        let index = records.length;
        if index == CAPACITY {
            records.dropped += 1;
            return;
        }
        records.rows[index] = Row {
            timestamp,
            space: self.space,
            mapping: self.mapping,
            address: self.address,
            page,
            missing: self.missing,
            cached,
        };
        records.length += 1;
    }
}

pub(super) fn reset() {
    for records in &RECORDS {
        let mut records = records.lock_irqsave();
        records.length = 0;
        records.dropped = 0;
    }
}

pub(super) fn write_rows(text: &mut String) {
    let mut stored = 0;
    let mut dropped = 0;
    for records in &RECORDS {
        let records = records.lock_irqsave();
        stored += records.length;
        dropped += records.dropped;
    }
    writeln!(
        text,
        "around_meta {WINDOW_PAGES} {} {stored} {dropped}",
        CAPACITY * SHARDS
    )
    .unwrap();
    for records in &RECORDS {
        let length = records.lock_irqsave().length;
        for index in 0..length {
            let row = records.lock_irqsave().rows[index];
            writeln!(
                text,
                "around {} {} {} {} {} {} {}",
                row.timestamp,
                row.space,
                row.mapping,
                row.address,
                row.page,
                row.missing,
                row.cached
            )
            .unwrap();
        }
    }
}
