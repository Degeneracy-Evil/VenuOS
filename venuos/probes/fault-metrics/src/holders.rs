//! Fixed-size lock hold summaries. Collisions contribute to an overflow row.
use alloc::string::String;
use core::{fmt::Write, panic::Location};

const SLOTS: usize = 64;
const PROBES: usize = 8;

#[derive(Clone, Copy, Default)]
pub(super) struct Holds {
    pub calls: u64,
    pub total_ns: u64,
    pub max_ns: u64,
    pub over_1ms: u64,
}

impl Holds {
    const EMPTY: Self = Self {
        calls: 0,
        total_ns: 0,
        max_ns: 0,
        over_1ms: 0,
    };

    fn record(&mut self, ns: u64) {
        self.calls += 1;
        self.total_ns += ns;
        self.max_ns = self.max_ns.max(ns);
        self.over_1ms += u64::from(ns >= 1_000_000);
    }

    pub fn merge(&mut self, other: Self) {
        self.calls += other.calls;
        self.total_ns += other.total_ns;
        self.max_ns = self.max_ns.max(other.max_ns);
        self.over_1ms += other.over_1ms;
    }
}

#[derive(Clone, Copy)]
pub(super) struct HoldRow {
    pub key: u64,
    pub site: &'static Location<'static>,
    pub stats: Holds,
}

impl HoldRow {
    pub fn write_to(self, text: &mut String) {
        write!(
            text,
            "hold {} {} {} {} {} {} {} ",
            self.key,
            self.site.line(),
            self.site.column(),
            self.stats.calls,
            self.stats.total_ns,
            self.stats.max_ns,
            self.stats.over_1ms
        )
        .unwrap();
        for byte in self.site.file().bytes() {
            write!(text, "{byte:02x}").unwrap();
        }
        text.push('\n');
    }
}

pub(super) struct HoldTable {
    rows: [Option<HoldRow>; SLOTS],
    pub overflow: Holds,
}

impl HoldTable {
    pub const fn new() -> Self {
        Self {
            rows: [None; SLOTS],
            overflow: Holds::EMPTY,
        }
    }

    pub fn record(&mut self, key: u64, site: &'static Location<'static>, ns: u64) {
        let hash = (key.wrapping_mul(0x9e37_79b9)
            ^ u64::from(site.line()).wrapping_mul(0x85eb_ca6b)
            ^ u64::from(site.column())) as usize;
        for offset in 0..PROBES {
            let row = &mut self.rows[hash.wrapping_add(offset) % SLOTS];
            match row {
                Some(row) if row.key == key && row.site == site => {
                    row.stats.record(ns);
                    return;
                }
                Some(_) => {}
                None => {
                    let mut stats = Holds::EMPTY;
                    stats.record(ns);
                    *row = Some(HoldRow { key, site, stats });
                    return;
                }
            }
        }
        self.overflow.record(ns);
    }

    pub fn rows(&self) -> [Option<HoldRow>; SLOTS] {
        self.rows
    }
}
