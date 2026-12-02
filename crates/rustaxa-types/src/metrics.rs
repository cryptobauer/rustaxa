//! Bounded elapsed time measurements for validator operations.

use std::time::Duration;

/// Inclusive finite bucket boundaries in seconds.
pub const DURATION_BUCKETS_SECONDS: [f64; 8] = [0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 1.0];

/// Process-lifetime elapsed time observations. Each sample updates at most one bucket.
#[derive(Clone, Debug, Default)]
pub struct DurationHistogram {
    finite_counts: [u64; DURATION_BUCKETS_SECONDS.len()],
    count: u64,
    sum_seconds: f64,
}

impl DurationHistogram {
    pub fn observe(&mut self, elapsed: Duration) {
        let seconds = elapsed.as_secs_f64();
        let index = DURATION_BUCKETS_SECONDS.partition_point(|bound| *bound < seconds);
        if let Some(count) = self.finite_counts.get_mut(index) {
            *count += 1;
        }
        self.count += 1;
        self.sum_seconds += seconds;
    }

    /// Returns cumulative bucket counts in ascending boundary order.
    pub fn buckets(&self) -> [u64; DURATION_BUCKETS_SECONDS.len()] {
        let mut total = 0;
        self.finite_counts.map(|count| {
            total += count;
            total
        })
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    pub fn sum_seconds(&self) -> f64 {
        self.sum_seconds
    }
}
