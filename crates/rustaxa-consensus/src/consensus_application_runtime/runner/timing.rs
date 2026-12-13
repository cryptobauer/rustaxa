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

    pub(super) fn cert_poll_due(
        self,
        now_ms: u64,
        snapshot: &crate::pbft_manager::PbftManagerRuntimeSnapshot,
        (deadline_ms, poll_ms): (u64, u64),
    ) -> bool {
        let elapsed = self.round_elapsed_ms(now_ms);
        snapshot.state == PbftManagerRuntimeStateCode::Certify
            && (self.period, self.round) == (snapshot.period, snapshot.round)
            && !snapshot.has_cert_voted_block
            && elapsed >= snapshot.current_round_lambda_ms.saturating_mul(2)
            && deadline_ms
                .checked_sub(poll_ms)
                .is_some_and(|end| elapsed <= end)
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

#[test]
fn dag_deferral_ends_after_the_last_cert_poll_or_a_cursor_change() {
    use crate::pbft_manager::{PbftManagerStartupRestoreFact, restore_pbft_manager_runtime};
    let mut snapshot = restore_pbft_manager_runtime(PbftManagerStartupRestoreFact {
        current_period: 128,
        persisted_round: 1,
        persisted_step: 1,
        cacti_active_at_chain_size: true,
        rounds_count_dynamic_lambda: 0,
        persisted_dynamic_lambda_ms: 1390,
        genesis_lambda_ms: 1390,
        cacti_lambda_max_ms: 1500,
        cacti_lambda_default_ms: 1390,
        executed_pbft_block: false,
        already_next_voted_value: false,
        already_next_voted_null: false,
    });
    let mut timing = ConsensusTimingOrigins::new(100);
    timing.observe(128, 1, 100);
    let due = |elapsed: u64, cursor: &crate::pbft_manager::PbftManagerRuntimeSnapshot| {
        timing.cert_poll_due(100 + elapsed, cursor, (5560, 100))
    };
    assert!(!due(5125, &snapshot));
    snapshot.state = PbftManagerRuntimeStateCode::Certify;
    snapshot.step = 3;
    assert!(!due(2779, &snapshot));
    for elapsed in [2780, 5125, 5225, 5460] {
        assert!(due(elapsed, &snapshot));
    }
    assert!(!due(5461, &snapshot));
    assert!(!timing.cert_poll_due(5225, &snapshot, (90, 100)));
    snapshot.has_cert_voted_block = true;
    assert!(!due(5225, &snapshot));
    snapshot.has_cert_voted_block = false;
    snapshot.round = 2;
    assert!(!due(5225, &snapshot));
    snapshot.round = 1;
    snapshot.period += 1;
    assert!(!due(5225, &snapshot));
}
