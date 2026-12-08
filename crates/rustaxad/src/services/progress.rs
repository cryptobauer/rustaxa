//! Reports finalized progress from durable observations.

use rustaxa_consensus::ConsensusLiveStatus;
use rustaxa_types::validator_signals;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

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

    pub(super) fn record_finalization(&self, period: u64, hash: [u8; 32]) -> bool {
        let (observed, wall) = {
            let mut state = self.state.lock().expect("progress lock");
            if period <= state.finalized_period {
                return false;
            }
            state.finalized_period = period;
            let observed = Instant::now();
            state.last_advance = Some(observed);
            let wall = validator_signals::capture_enabled().then(SystemTime::now);
            (observed, wall)
        };
        validator_signals::record_finalization(period, hash, observed, wall);
        tracing::debug!(target: "rustaxa::consensus", event = "block_finalized",
            finalized_period = period, block_hash = %hex::encode(hash), "Finalized block");
        true
    }

    pub(super) fn finalization(&self) -> (u64, Option<Instant>) {
        let state = self.state.lock().expect("progress lock");
        (state.finalized_period, state.last_advance)
    }

    pub(super) fn report(
        &self,
        sample: impl FnOnce() -> (Option<u64>, Option<ConsensusLiveStatus>),
    ) {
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
                state.last_advance.map(|advance| {
                    u64::try_from(now.duration_since(advance).as_millis()).unwrap_or(u64::MAX)
                }),
                state.last_advance.is_none().then(|| {
                    u64::try_from(now.duration_since(state.observed_since).as_millis())
                        .unwrap_or(u64::MAX)
                }),
            )
        };
        let (peer_target_period, status) = sample();
        tracing::info!(target: "rustaxa::consensus", event = "finalization_progress",
            finalized_period, periods_advanced, time_since_advance_ms = age_ms,
            time_since_advance_lower_bound_ms = age_lower_bound_ms, peer_target_period,
            pbft_period = status.map(|status| status.period),
            pbft_round = status.map(|status| status.round),
            pbft_step = status.map(|status| status.step),
            "Finalization progress");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn progress_samples_status_only_when_due_and_reports_with_or_without_it() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let writer = file.reopen().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_writer(move || writer.try_clone().unwrap())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let progress = Progress::new(8);
            progress.report(|| panic!("sample before the report is due"));
            progress.record_finalization(9, [0; 32]);
            progress.state.lock().unwrap().next_summary = Instant::now();
            progress.report(|| {
                (
                    Some(14),
                    Some(ConsensusLiveStatus {
                        period: 10,
                        round: 4,
                        step: 3,
                        finalized_chain_size: 9,
                        syncing_period: 10,
                        sync_queue_size: 0,
                    }),
                )
            });
            progress.state.lock().unwrap().next_summary = Instant::now();
            progress.report(|| (None, None));
        });
        let records: Vec<Value> = std::fs::read_to_string(file.path())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(records.len(), 2);
        for record in &records {
            assert_eq!(record["target"], "rustaxa::consensus");
            assert_eq!(record["level"], "INFO");
            assert_eq!(record["fields"]["event"], "finalization_progress");
            assert_eq!(record["fields"]["finalized_period"].as_u64(), Some(9));
            assert!(record["fields"]["time_since_advance_ms"].is_u64());
        }
        let fields = &records[0]["fields"];
        assert_eq!(fields["periods_advanced"].as_u64(), Some(1));
        assert_eq!(fields["peer_target_period"].as_u64(), Some(14));
        assert_eq!(fields["pbft_period"].as_u64(), Some(10));
        assert_eq!(fields["pbft_round"].as_u64(), Some(4));
        assert_eq!(fields["pbft_step"].as_u64(), Some(3));
        let fields = &records[1]["fields"];
        assert_eq!(fields["periods_advanced"].as_u64(), Some(0));
        assert!(fields.get("pbft_period").is_none());
        assert!(fields.get("pbft_round").is_none());
        assert!(fields.get("pbft_step").is_none());
    }
}
