//! Collects node metrics for the Prometheus endpoint.

mod exposition;
mod requests;
mod scrapes;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use requests::RequestDurations;
use scrapes::Scrapes;

/// Current gauges sampled from the network, transaction pool, and PBFT owners.
#[derive(Clone, Copy, Debug, Default)]
pub struct StatusSample {
    pub peers_count: u64,
    pub discovered_peers_count: u64,
    pub syncing_duration_sec: u64,
    pub queue_transactions_count: u64,
    /// Current gas bid in wei.
    pub gas_price: f64,
    pub pbft_period: u64,
    pub pbft_round: u64,
    pub pbft_step: u64,
    pub pbft_votes_count: u64,
}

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
}

#[derive(Clone, Copy, Debug, Default)]
struct Gauges {
    status: Option<StatusSample>,
    finalized_block: Option<FinalizedBlock>,
}

impl Metrics {
    /// Publishes a complete sample each time the polling task reads the owners.
    pub fn update_status(&self, sample: StatusSample) {
        self.gauges.lock().unwrap().status = Some(sample);
    }

    /// Sets all three block gauges from the same committed event.
    /// These gauges appear only after the first observed finalization.
    pub fn record_finalized_block(&self, block: FinalizedBlock) {
        self.gauges.lock().unwrap().finalized_block = Some(block);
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
        let gauges = *self.gauges.lock().unwrap();
        let mut text = String::new();
        {
            let mut scrapes = self.scrapes.lock().unwrap();
            scrapes.write(&mut text, Instant::now());
        }
        exposition::write_gauges(&mut text, gauges);
        self.requests.lock().unwrap().write(&mut text);
        text
    }
}

#[cfg(test)]
mod tests;
