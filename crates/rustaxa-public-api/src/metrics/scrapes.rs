//! Records the Prometheus endpoint's own scrape totals and recent latency.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::time::{Duration, Instant};

use super::exposition::write_family;

const WINDOW_COUNT: usize = 5;
const WINDOW_SECONDS: u64 = 12;
const QUANTILES: [(u128, &str); 3] = [(50, "0.5"), (90, "0.9"), (99, "0.99")];

type LatencyCounts = BTreeMap<u128, u64>;

pub(super) struct Scrapes {
    total: u64,
    bytes: u128,
    sum_micros: u128,
    window_start: Instant,
    current_window: usize,
    windows: [LatencyCounts; WINDOW_COUNT],
    recent: LatencyCounts,
    recent_total: u64,
}

impl Default for Scrapes {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl Scrapes {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            total: 0,
            bytes: 0,
            sum_micros: 0,
            window_start: now,
            current_window: 0,
            windows: Default::default(),
            recent: LatencyCounts::new(),
            recent_total: 0,
        }
    }

    pub(super) fn record(&mut self, bytes: usize, elapsed: Duration, now: Instant) {
        self.rotate(now);
        let micros = elapsed.as_micros();
        self.total += 1;
        self.bytes += bytes as u128;
        self.sum_micros += micros;
        let bin = latency_bin(micros);
        *self.windows[self.current_window].entry(bin).or_default() += 1;
        *self.recent.entry(bin).or_default() += 1;
        self.recent_total += 1;
    }

    pub(super) fn write(&mut self, text: &mut String, now: Instant) {
        self.rotate(now);
        let transferred = "exposer_transferred_bytes_total";
        write_family(
            text,
            transferred,
            "Transferred bytes to metrics services",
            "counter",
        );
        writeln!(text, "{transferred} {}", self.bytes).unwrap();

        let scrapes = "exposer_scrapes_total";
        write_family(
            text,
            scrapes,
            "Number of times metrics were scraped",
            "counter",
        );
        writeln!(text, "{scrapes} {}", self.total).unwrap();

        let latency = "exposer_request_latencies";
        write_family(
            text,
            latency,
            "Latencies of serving scrape requests, in microseconds",
            "summary",
        );
        writeln!(text, "{latency}_count {}", self.total).unwrap();
        writeln!(text, "{latency}_sum {}", self.sum_micros).unwrap();
        for ((_, quantile), value) in QUANTILES.into_iter().zip(self.quantiles()) {
            write!(text, "{latency}{{quantile=\"{quantile}\"}} ").unwrap();
            match value {
                Some(micros) => writeln!(text, "{micros}").unwrap(),
                None => text.push_str("Nan\n"),
            }
        }
    }

    fn rotate(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.window_start);
        let transitions = elapsed.as_secs() / WINDOW_SECONDS;
        if transitions == 0 {
            return;
        }
        self.window_start =
            now - Duration::new(elapsed.as_secs() % WINDOW_SECONDS, elapsed.subsec_nanos());
        for _ in 0..transitions.min(WINDOW_COUNT as u64) {
            self.current_window = (self.current_window + 1) % WINDOW_COUNT;
            for (latency, expired_count) in std::mem::take(&mut self.windows[self.current_window]) {
                self.recent_total -= expired_count;
                let std::collections::btree_map::Entry::Occupied(mut bin) =
                    self.recent.entry(latency)
                else {
                    unreachable!("recent counts include each window");
                };
                *bin.get_mut() -= expired_count;
                if *bin.get() == 0 {
                    bin.remove();
                }
            }
        }
    }

    fn quantiles(&self) -> [Option<u128>; QUANTILES.len()] {
        let total = u128::from(self.recent_total);
        let ranks = QUANTILES.map(|(percent, _)| (percent * total / 100).max(1));
        let mut result = [None; QUANTILES.len()];
        let mut observed = 0;
        let mut next = 0;
        for (&micros, &count) in &self.recent {
            observed += u128::from(count);
            while next < ranks.len() && observed >= ranks[next] {
                result[next] = Some(micros);
                next += 1;
            }
            if next == ranks.len() {
                break;
            }
        }
        result
    }
}

fn latency_bin(micros: u128) -> u128 {
    // Keep eight significant bits. This bounds the number of latency bins
    // independently of the scrape rate and keeps small measurements exact.
    let shift = micros.checked_ilog2().unwrap_or(0).saturating_sub(7);
    (micros >> shift) << shift
}
