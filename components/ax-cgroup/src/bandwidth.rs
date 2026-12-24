//! Aggregate CPU runtime windows for the unified hierarchy. The scheduler
//! publishes deltas to the existing CPU ledger. No timer callback touches
//! membership or sleeps while holding an accounting lock.
use alloc::string::String;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::{CgroupError, CgroupNode, CgroupResult, sync::RawSpinLock};

static LIMITED: AtomicUsize = AtomicUsize::new(0);

/// A single load on the normal, unthrottled return-to-user path.
pub fn cpu_bandwidth_active() -> bool {
    LIMITED.load(Ordering::Acquire) != 0
}

#[derive(Default)]
struct Window {
    quota: Option<u64>,
    period: u64,
    start: u64,
    baseline: u64,
    throttled_since: Option<u64>,
    periods: u64,
    throttles: u64,
    throttled_ns: u64,
}

impl Window {
    fn finish_throttle(&mut self, now: u64) {
        if let Some(start) = self.throttled_since.take() {
            let end = now.min(self.start.saturating_add(self.period));
            self.throttled_ns = self.throttled_ns.saturating_add(end.saturating_sub(start));
        }
    }

    fn configure(&mut self, quota: Option<u64>, period: u64, now: u64, runtime: u64) {
        self.finish_throttle(now);
        if self.quota.is_some() != quota.is_some() {
            if quota.is_some() {
                LIMITED.fetch_add(1, Ordering::Release);
            } else {
                LIMITED.fetch_sub(1, Ordering::Release);
            }
        }
        self.quota = quota;
        self.period = period;
        self.start = now;
        self.baseline = runtime;
    }

    fn refresh(&mut self, now: u64, runtime: u64) {
        if self.quota.is_none() {
            return;
        }
        let elapsed = now.saturating_sub(self.start);
        if elapsed >= self.period {
            self.finish_throttle(now);
            let count = elapsed / self.period;
            self.periods = self.periods.saturating_add(count);
            self.start += count * self.period;
            self.baseline = runtime;
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if self.quota.is_some() {
            LIMITED.fetch_sub(1, Ordering::Release);
        }
    }
}

pub(crate) struct Bandwidth(RawSpinLock<Window>);

impl Bandwidth {
    pub(crate) fn new() -> Self {
        Self(RawSpinLock::new(Window {
            period: 100_000_000,
            ..Default::default()
        }))
    }

    pub(crate) fn reset(&self) {
        self.0.lock_irqsave().configure(None, 100_000_000, 0, 0);
    }
}

fn micros(token: &str) -> CgroupResult<u64> {
    token
        .parse::<u64>()
        .ok()
        .filter(|&us| us >= 1000 && token.as_bytes()[0].is_ascii_digit())
        .and_then(|us| us.checked_mul(1000))
        .ok_or(CgroupError::InvalidInput)
}

impl CgroupNode {
    pub fn has_cpu_interface(&self) -> bool {
        self.parent().is_some() && self.available_controllers().contains(&"cpu")
    }

    pub fn cpu_max(&self) -> CgroupResult<String> {
        if !self.has_cpu_interface() || !self.is_online() {
            return Err(CgroupError::NotFound);
        }
        let state = self.cpu.bandwidth.0.lock_irqsave();
        let (quota, period) = (state.quota, state.period / 1000);
        drop(state);
        Ok(match quota {
            Some(ns) => alloc::format!("{} {period}\n", ns / 1000),
            None => alloc::format!("max {period}\n"),
        })
    }

    pub fn set_cpu_max(&self, text: &str, now: u64) -> CgroupResult<()> {
        let mut args = text.split_ascii_whitespace();
        let quota = match args.next().ok_or(CgroupError::InvalidInput)? {
            "max" => None,
            q => Some(micros(q)?),
        };
        let period = args.next().map(micros).transpose()?;
        if period.is_some_and(|ns| ns > 1_000_000_000) || args.next().is_some() {
            return Err(CgroupError::InvalidInput);
        }
        let mut state = self.cpu.bandwidth.0.lock_irqsave();
        if !self.has_cpu_interface() || !self.is_online() {
            return Err(CgroupError::NotFound);
        }
        let period = period.unwrap_or(state.period);
        state.configure(quota, period, now, self.cpu.runtime());
        Ok(())
    }

    fn local_delay(&self, now: u64) -> u64 {
        let mut state = self.cpu.bandwidth.0.lock_irqsave();
        let Some(quota) = state.quota else { return 0 };
        let runtime = self.cpu.runtime();
        state.refresh(now, runtime);
        if runtime.saturating_sub(state.baseline) < quota {
            return 0;
        }
        if state.throttled_since.is_none() {
            state.throttled_since = Some(now);
            state.throttles = state.throttles.saturating_add(1);
        }
        state.start.saturating_add(state.period).saturating_sub(now)
    }

    /// Siblings consume the same parent budget. A leaf with no controller
    /// still waits when an ancestor is out of runtime.
    pub fn cpu_delay_ns(&self, now: u64) -> u64 {
        let mut delay = self.local_delay(now);
        let mut ancestor = self.parent();
        while let Some(node) = ancestor {
            delay = delay.max(node.local_delay(now));
            ancestor = node.parent();
        }
        delay
    }

    pub fn cpu_stat_at(&self, now: u64) -> String {
        use core::fmt::Write;
        let mut text = self.cpu_stat();
        if self.has_cpu_interface() {
            let mut state = self.cpu.bandwidth.0.lock_irqsave();
            state.refresh(now, self.cpu.runtime());
            let elapsed = state.throttled_since.map_or(0, |t| now.saturating_sub(t));
            let (periods, throttles, ns) = (
                state.periods,
                state.throttles,
                state.throttled_ns.saturating_add(elapsed),
            );
            drop(state);
            let _ = write!(
                text,
                "nr_periods {periods}\nnr_throttled {throttles}\nthrottled_usec {}\n",
                ns / 1000
            );
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_parent_window_and_controller_lifetime() {
        let root = CgroupNode::new_root();
        root.write_subtree_control("+cpu").unwrap();
        let parent = root.create_child("p").unwrap();
        let a = parent.create_child("a").unwrap();
        let b = parent.create_child("b").unwrap();
        parent.set_cpu_max("2000 10000", 0).unwrap();
        a.account_cpu(1_200_000, 300_000);
        assert_eq!(b.cpu_delay_ns(2_000_000), 0);
        b.account_cpu(500_000, 0);
        assert_eq!(a.cpu_delay_ns(3_000_000), 7_000_000);
        assert_eq!(b.cpu_delay_ns(4_000_000), 6_000_000);
        assert_eq!(a.cpu_delay_ns(10_000_000), 0);
        assert!(
            parent
                .cpu_stat_at(11_000_000)
                .ends_with("nr_periods 1\nnr_throttled 1\nthrottled_usec 7000\n")
        );
        for bad in [
            "0",
            "999",
            "+2000",
            "2000 1000001",
            "max 10000 extra",
            "max 0",
            "",
        ] {
            assert_eq!(parent.set_cpu_max(bad, 0), Err(CgroupError::InvalidInput));
        }
        assert_eq!(parent.cpu_max().unwrap(), "2000 10000\n");
        parent.set_cpu_max("max", 11_000_000).unwrap();
        assert_eq!(parent.cpu_max().unwrap(), "max 10000\n");
        parent.set_cpu_max("1000", 12_000_000).unwrap();
        root.write_subtree_control("-cpu").unwrap();
        a.account_cpu(2_000_000, 0);
        assert_eq!(a.cpu_delay_ns(15_000_000), 0);
        root.write_subtree_control("+cpu").unwrap();
        assert_eq!(parent.cpu_max().unwrap(), "max 100000\n");
    }
}
