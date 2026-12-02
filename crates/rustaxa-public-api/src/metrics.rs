//! Collects node metrics for the Prometheus endpoint.

pub(crate) mod delivery;
mod exposition;
mod followup;
mod operations;
mod pbft;
mod requests;
mod scrapes;
pub(crate) mod validator;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rustaxa_consensus::{ValidatorParticipationStatus, ValidatorVoteCounts, ValidatorVoteOutcomes};
use rustaxa_execution::production_owner::socket_host::{
    ConnectionMetricsSnapshot, SyncMetricsSnapshot,
};
use rustaxa_execution::production_owner::{ExecutionMetricsSnapshot, SigningFailureCounts};

use requests::RequestDurations;
use scrapes::Scrapes;
use validator::{Collector, Validator, unix_seconds};

/// Gauges from one committed FinalChain block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FinalizedBlock {
    pub number: u64,
    pub transactions_count: u64,
    pub timestamp: u64,
}

/// Transport used to receive an RPC request.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Connection {
    Http,
    WebSocket,
}

impl Connection {
    fn label(self) -> &'static str {
        match self {
            Self::Http => "HTTP",
            Self::WebSocket => "WebSocket",
        }
    }
}

/// Metrics for one running node. All listeners share the same collector.
#[derive(Default)]
pub struct Metrics {
    gauges: Mutex<Gauges>,
    requests: Mutex<RequestDurations>,
    scrapes: Mutex<Scrapes>,
    delivery: delivery::Delivery,
    log_drops: OnceLock<Arc<AtomicU64>>,
}

#[derive(Clone, Default)]
struct Gauges {
    validator: Validator,
    operations: operations::Operations,
    connection_metrics: Option<ConnectionMetricsSnapshot>,
    finalized_block: Option<FinalizedBlock>,
}

impl Metrics {
    pub(crate) fn delivery(&self) -> &delivery::Delivery {
        &self.delivery
    }

    /// Shares the log sink's process-lifetime drop count with the endpoint.
    pub(crate) fn link_log_drops(&self, counter: Arc<AtomicU64>) {
        let _ = self.log_drops.set(counter);
    }

    pub(crate) fn initialize_finalized_period(&self, period: u64) {
        self.gauges.lock().unwrap().validator.finalized_period = Some(period);
    }

    pub(crate) fn advance_finalized_period(&self, period: u64) -> bool {
        let mut gauges = self.gauges.lock().unwrap();
        let validator = &mut gauges.validator;
        if validator
            .finalized_period
            .is_some_and(|head| period <= head)
        {
            return false;
        }
        validator.finalized_period = Some(period);
        validator.finalization_advances += 1;
        validator.last_advance = Some(unix_seconds());
        true
    }

    pub(crate) fn record_operations(
        &self,
        execution: Option<ExecutionMetricsSnapshot>,
        sync: Option<SyncMetricsSnapshot>,
    ) {
        self.gauges.lock().unwrap().operations = operations::Operations { execution, sync };
    }

    pub(crate) fn record_connection_metrics(&self, snapshot: ConnectionMetricsSnapshot) {
        self.gauges.lock().unwrap().connection_metrics = Some(snapshot);
    }

    pub(crate) fn record_participation(
        &self,
        votes: ValidatorVoteCounts,
        outcomes: ValidatorVoteOutcomes,
        participation: ValidatorParticipationStatus,
        signing_failures: SigningFailureCounts,
    ) {
        let mut gauges = self.gauges.lock().unwrap();
        gauges.validator.vote_counts = votes;
        gauges.validator.vote_outcomes = outcomes;
        gauges.validator.participation = participation;
        gauges.validator.signing_failures = signing_failures;
    }

    pub(crate) fn record_sync_target(&self, target: Option<u64>) {
        self.gauges.lock().unwrap().validator.sync_target_period = target;
    }

    pub(crate) fn record_sample(
        &self,
        collector: Collector,
        timestamp: f64,
        publish: impl FnOnce(&mut Validator),
    ) {
        let mut gauges = self.gauges.lock().unwrap();
        publish(&mut gauges.validator);
        gauges.validator.collectors[collector as usize].last_success = Some(timestamp);
    }

    pub(crate) fn record_sample_error(&self, collector: Collector) {
        let mut gauges = self.gauges.lock().unwrap();
        if matches!(collector, Collector::PbftQuorum) {
            gauges.validator.pbft_round = None;
        }
        gauges.validator.collectors[collector as usize].errors += 1;
    }

    /// Sets all three block gauges from the same committed event.
    /// These gauges appear only after the first observed finalization.
    pub fn record_finalized_block(&self, block: FinalizedBlock) {
        let mut gauges = self.gauges.lock().unwrap();
        gauges.finalized_block = Some(block);
        gauges.validator.collectors[Collector::FinalizedDetail as usize].last_success =
            Some(unix_seconds());
    }

    /// Observes the elapsed processing time, in whole microseconds, for each
    /// method found in the received request. `ip` is the client's metric label.
    /// Keeps the first 4,096 distinct transport, IP and method combinations until restart.
    /// Excess combinations share the transport's overflow histogram.
    /// Replaces invalid UTF-8 in method labels with the replacement character.
    pub fn observe_request(
        &self,
        request: &[u8],
        ip: &str,
        connection: Connection,
        elapsed: Duration,
    ) {
        let mut methods = requests::methods(request);
        if let Some(first) = methods.next() {
            self.requests.lock().unwrap().observe(
                connection,
                ip,
                elapsed.as_micros(),
                std::iter::once(first).chain(methods),
            );
        }
    }

    /// Adds the encoded body size and whole microseconds for a completed scrape.
    /// Call after generating the response so its statistics appear on the next scrape.
    /// Counts and sums include all scrapes. Quantiles use five 12-second windows.
    pub fn record_scrape(&self, body_bytes: usize, elapsed: Duration) {
        let mut scrapes = self.scrapes.lock().unwrap();
        scrapes.record(body_bytes, elapsed, Instant::now());
    }

    /// Formats the gauges, request histograms, and prior scrape statistics as Prometheus text.
    pub fn scrape(&self) -> String {
        let gauges = self.gauges.lock().unwrap().clone();
        let mut text = String::new();
        {
            let mut scrapes = self.scrapes.lock().unwrap();
            scrapes.write(&mut text, Instant::now());
        }
        exposition::write_gauges(&mut text, &gauges);
        validator::write_validator(&mut text, gauges.validator);
        pbft::write_vote_outcomes(&mut text, gauges.validator.vote_outcomes);
        if let Some(round) = gauges.validator.pbft_round {
            pbft::write_round(&mut text, round);
        }
        operations::write(&mut text, gauges.operations);
        self.requests.lock().unwrap().write(&mut text);
        self.delivery.write(&mut text);
        followup::write_delivery(&mut text, &self.delivery);
        if let Some(connections) = gauges.connection_metrics {
            followup::write_connections(&mut text, connections);
        }
        if let Some(counter) = self.log_drops.get() {
            exposition::write_counter(
                &mut text,
                "rustaxa_log_records_dropped_total",
                "Log records dropped when the output queue was full",
                counter.load(Ordering::Relaxed),
            );
        }
        text
    }
}

#[cfg(test)]
mod tests;
