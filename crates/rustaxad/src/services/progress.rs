//! Reports finalized progress from durable observations.

use std::sync::Mutex;
use std::time::{Duration, Instant};

const SUMMARY_INTERVAL: Duration = Duration::from_secs(60);

pub(super) struct Progress {
    state: Mutex<State>,
}

struct State {
    finalized_period: u64,
    previous_summary_period: u64,
    last_advance: Option<Instant>,
    observed_since: Instant,
    next_summary: Instant,
}

impl Progress {
    pub(super) fn new(restored_period: u64) -> Self {
        let now = Instant::now();
        Self {
            state: Mutex::new(State {
                finalized_period: restored_period,
                previous_summary_period: restored_period,
                last_advance: None,
                observed_since: now,
                next_summary: now + SUMMARY_INTERVAL,
            }),
        }
    }

    pub(super) fn record_finalization(&self, period: u64, hash: [u8; 32]) {
        {
            let mut state = self.state.lock().expect("progress lock");
            if period <= state.finalized_period {
                return;
            }
            state.finalized_period = period;
            state.last_advance = Some(Instant::now());
        }
        tracing::debug!(target: "rustaxa::consensus", event = "block_finalized",
            finalized_period = period, block_hash = %hex::encode(hash), "Finalized block");
    }

    pub(super) fn report(&self, sync_target: impl FnOnce() -> Option<u64>) {
        let (finalized_period, periods_advanced, age_ms, age_lower_bound_ms) = {
            let mut state = self.state.lock().expect("progress lock");
            let now = Instant::now();
            if now < state.next_summary {
                return;
            }
            let periods_advanced = state.finalized_period - state.previous_summary_period;
            state.previous_summary_period = state.finalized_period;
            state.next_summary = now + SUMMARY_INTERVAL;
            (
                state.finalized_period,
                periods_advanced,
                state
                    .last_advance
                    .map(|advance| now.duration_since(advance).as_millis() as u64),
                state
                    .last_advance
                    .is_none()
                    .then(|| now.duration_since(state.observed_since).as_millis() as u64),
            )
        };
        let peer_target_period = sync_target();
        tracing::info!(target: "rustaxa::consensus", event = "finalization_progress",
            finalized_period, periods_advanced, time_since_advance_ms = age_ms,
            time_since_advance_lower_bound_ms = age_lower_bound_ms, peer_target_period,
            "Finalization progress");
    }
}
