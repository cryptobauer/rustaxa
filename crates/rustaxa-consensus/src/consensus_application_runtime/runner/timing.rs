//! Tracks period, round, and finish-poll timing origins for one run.

use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in super::super) struct ConsensusTimingOrigins {
    period: u64,
    round: u64,
    period_started_ms: u64,
    round_started_ms: u64,
    pub(super) finish_poll_started_ms: u64,
}

impl ConsensusTimingOrigins {
    pub(in super::super) fn new(now_ms: u64) -> Self {
        Self {
            period: 0,
            round: 0,
            period_started_ms: now_ms,
            round_started_ms: now_ms,
            finish_poll_started_ms: now_ms,
        }
    }

    /// Observes the authoritative cursor and resets both timing epochs when a
    /// period advances, even when the new period starts at the same round.
    pub(in super::super) fn observe(&mut self, period: u64, round: u64, now_ms: u64) {
        if period != self.period {
            self.period = period;
            self.round = round;
            self.period_started_ms = now_ms;
            self.round_started_ms = now_ms;
        } else if round != self.round {
            self.round = round;
            self.round_started_ms = now_ms;
        }
    }

    pub(super) fn state_action_timing(self, now_ms: u64) -> ConsensusStateActionRequest {
        ConsensusStateActionRequest {
            round_elapsed_ms: self.round_elapsed_ms(now_ms),
            finish_poll_elapsed_ms: now_ms.saturating_sub(self.finish_poll_started_ms),
        }
    }

    pub(in super::super) fn period_elapsed_ms(self, now_ms: u64) -> u64 {
        now_ms.saturating_sub(self.period_started_ms)
    }

    pub(in super::super) fn round_elapsed_ms(self, now_ms: u64) -> u64 {
        now_ms.saturating_sub(self.round_started_ms)
    }
}
