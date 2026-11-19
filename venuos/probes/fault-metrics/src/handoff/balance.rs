use alloc::string::String;
use core::fmt::Write;

use super::super::DATA;

/// The scheduler path that committed a transfer out of the source runqueue.
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
pub enum BalanceReason {
    IdlePull,
    FairPeriodic,
    RtDeadlinePush,
}

const REASONS: &[(BalanceReason, &str)] = &[
    (BalanceReason::IdlePull, "idle_pull"),
    (BalanceReason::FairPeriodic, "fair_periodic"),
    (BalanceReason::RtDeadlinePush, "rt_deadline_push"),
];

/// Eligibility in the Fair idle-target scan at the initial wake.
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
pub enum WakeCpuState {
    Unknown,
    Unavailable,
    Busy,
    Idle,
}

impl WakeCpuState {
    fn from_bits(bits: u8) -> Self {
        match bits & 0b11 {
            1 => Self::Unavailable,
            2 => Self::Busy,
            3 => Self::Idle,
            _ => Self::Unknown,
        }
    }
}

/// How the wake established its initial runqueue.
#[derive(Clone, Copy, Debug)]
pub enum WakePlacementKind {
    Selected,
    Retained,
}

const WAKE_STATES: &[(WakeCpuState, &str)] = &[
    (WakeCpuState::Unknown, "unknown"),
    (WakeCpuState::Unavailable, "unavailable"),
    (WakeCpuState::Busy, "busy"),
    (WakeCpuState::Idle, "idle"),
];

/// Transfer endpoints and their last published runnable counts before source commit.
#[derive(Clone, Copy, Debug)]
pub struct BalanceTransfer {
    pub reason: BalanceReason,
    pub source_cpu: u32,
    pub target_cpu: u32,
    pub source_runnable: u64,
    pub target_runnable: u64,
}

pub(super) struct WakePlacement {
    pub(super) target_cpu: u32,
    pub(super) kind: WakePlacementKind,
    observed: u64,
    eligible: u64,
    idle: u64,
}

impl WakePlacement {
    pub(super) fn capture(
        target_cpu: u32,
        kind: WakePlacementKind,
        cpus: impl Iterator<Item = WakeCpuState>,
    ) -> Self {
        let mut placement = Self {
            target_cpu,
            kind,
            observed: 0,
            eligible: 0,
            idle: 0,
        };
        for (index, state) in cpus.take(u64::BITS as usize).enumerate() {
            let bit = 1 << index;
            if matches!(state, WakeCpuState::Unknown) {
                continue;
            }
            placement.observed |= bit;
            match state {
                WakeCpuState::Idle => {
                    placement.eligible |= bit;
                    placement.idle |= bit;
                }
                WakeCpuState::Busy => placement.eligible |= bit,
                WakeCpuState::Unavailable | WakeCpuState::Unknown => {}
            }
        }
        placement
    }

    pub(super) fn cpu(&self, cpu: u32) -> WakeCpuState {
        let bit = 1_u64.checked_shl(cpu).unwrap_or_default();
        if self.observed & bit == 0 {
            return WakeCpuState::Unknown;
        }
        if self.idle & bit != 0 {
            WakeCpuState::Idle
        } else if self.eligible & bit != 0 {
            WakeCpuState::Busy
        } else {
            WakeCpuState::Unavailable
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct BalanceSample {
    reason: BalanceReason,
    source_runnable: u8,
    target_runnable: u8,
    wake: u8,
}

impl BalanceSample {
    pub(super) fn capture(transfer: BalanceTransfer, placement: Option<&WakePlacement>) -> Self {
        let wake_cpu = |cpu| placement.map_or(WakeCpuState::Unknown, |wake| wake.cpu(cpu));
        let rq_retained =
            placement.is_some_and(|wake| matches!(wake.kind, WakePlacementKind::Retained));
        // Keep this snapshot within four bytes in the PI wait token. A count
        // of 255 denotes at least 255 runnable tasks on the sampled CPU.
        Self {
            reason: transfer.reason,
            source_runnable: u8::try_from(transfer.source_runnable).unwrap_or(u8::MAX),
            target_runnable: u8::try_from(transfer.target_runnable).unwrap_or(u8::MAX),
            wake: wake_cpu(transfer.source_cpu) as u8
                | ((wake_cpu(transfer.target_cpu) as u8) << 2)
                | (u8::from(rq_retained) << 4),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Totals {
    count: u64,
    total_ns: u64,
    before_send_ns: u64,
    source_runnable: u64,
    target_runnable: u64,
    source_empty_at_send: u64,
    target_empty_at_send: u64,
    source_idle_at_wake: u64,
    source_observed_at_wake: u64,
    wake_rq_retained: u64,
}

impl Totals {
    const EMPTY: Self = Self {
        count: 0,
        total_ns: 0,
        before_send_ns: 0,
        source_runnable: 0,
        target_runnable: 0,
        source_empty_at_send: 0,
        target_empty_at_send: 0,
        source_idle_at_wake: 0,
        source_observed_at_wake: 0,
        wake_rq_retained: 0,
    };

    fn merge(&mut self, other: Self) {
        self.count += other.count;
        self.total_ns += other.total_ns;
        self.before_send_ns += other.before_send_ns;
        self.source_runnable += other.source_runnable;
        self.target_runnable += other.target_runnable;
        self.source_empty_at_send += other.source_empty_at_send;
        self.target_empty_at_send += other.target_empty_at_send;
        self.source_idle_at_wake += other.source_idle_at_wake;
        self.source_observed_at_wake += other.source_observed_at_wake;
        self.wake_rq_retained += other.wake_rq_retained;
    }
}

pub(crate) struct BalanceStats([[Totals; WAKE_STATES.len()]; REASONS.len()]);

impl BalanceStats {
    pub(crate) const EMPTY: Self = Self([[Totals::EMPTY; WAKE_STATES.len()]; REASONS.len()]);

    pub(super) fn record(&mut self, sample: BalanceSample, total_ns: u64, before_send_ns: u64) {
        let source_at_wake = WakeCpuState::from_bits(sample.wake);
        let target_at_wake = WakeCpuState::from_bits(sample.wake >> 2);
        self.0[sample.reason as usize][target_at_wake as usize].merge(Totals {
            count: 1,
            total_ns,
            before_send_ns,
            source_runnable: u64::from(sample.source_runnable),
            target_runnable: u64::from(sample.target_runnable),
            source_empty_at_send: u64::from(sample.source_runnable == 0),
            target_empty_at_send: u64::from(sample.target_runnable == 0),
            source_idle_at_wake: u64::from(matches!(source_at_wake, WakeCpuState::Idle)),
            source_observed_at_wake: u64::from(!matches!(source_at_wake, WakeCpuState::Unknown)),
            wake_rq_retained: u64::from(sample.wake & (1 << 4) != 0),
        });
    }
}

pub(crate) fn write_balance_rows(text: &mut String) {
    for &(reason, reason_name) in REASONS {
        for &(state, state_name) in WAKE_STATES {
            let mut total = Totals::EMPTY;
            for shard in &DATA {
                total.merge(shard.lock_irqsave().balance.0[reason as usize][state as usize]);
            }
            writeln!(
                text,
                "pi_balance {reason_name} {state_name} {} {} {} {} {} {} {} {} {} {}",
                total.count,
                total.total_ns,
                total.before_send_ns,
                total.source_runnable,
                total.target_runnable,
                total.source_empty_at_send,
                total.target_empty_at_send,
                total.source_idle_at_wake,
                total.source_observed_at_wake,
                total.wake_rq_retained,
            )
            .unwrap();
        }
    }
}
