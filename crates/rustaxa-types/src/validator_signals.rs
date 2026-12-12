//! Process-local validator observations with fixed label sets.

mod capture;
pub mod consensus;
pub mod execution;
pub mod network;
pub mod rpc;

use std::fmt::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

pub use capture::{
    Event, capture_enabled, configure_capture, monotonic_ns, record, record_finalization,
    write_capture,
};

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Set `RUSTAXA_VALIDATOR_SIGNALS` to `0` or `1` to override the default.
/// Setting `RUSTAXA_VALIDATOR_SIGNAL_CAPTURE` to `1` enables capture
/// independently of the metrics switch.
pub fn configure_from_environment(default_enabled: bool) {
    let enabled = match std::env::var_os("RUSTAXA_VALIDATOR_SIGNALS").as_deref() {
        Some(value) if value == "0" => false,
        Some(value) if value == "1" => true,
        _ => default_enabled,
    };
    configure_metrics(enabled);
    if std::env::var_os("RUSTAXA_VALIDATOR_SIGNAL_CAPTURE").as_deref() == Some("1".as_ref()) {
        configure_capture();
    }
}

fn configure_metrics(enabled: bool) {
    ENABLED.store(enabled, Relaxed);
}

#[inline]
pub fn metrics_enabled() -> bool {
    ENABLED.load(Relaxed)
}

pub trait Export: Sync {
    fn write(&self, text: &mut String);
    #[cfg(test)]
    fn series_limit(&self) -> usize;
}

struct Family<const N: usize, const M: usize> {
    name: &'static str,
    help: &'static str,
    keys: [&'static str; M],
    labels: [[&'static str; M]; N],
}

impl<const N: usize, const M: usize> Family<N, M> {
    fn header(&self, text: &mut String, kind: &str) {
        writeln!(
            text,
            "# HELP {} {}\n# TYPE {} {kind}",
            self.name, self.help, self.name
        )
        .expect("write metric header");
    }

    fn sample(
        &self,
        text: &mut String,
        index: usize,
        suffix: &str,
        extra: Option<(&str, &str)>,
        value: impl std::fmt::Display,
    ) {
        write!(text, "{}{suffix}", self.name).expect("write metric name");
        if M != 0 || extra.is_some() {
            text.push('{');
            for (position, (key, label)) in self.keys.iter().zip(self.labels[index]).enumerate() {
                if position != 0 {
                    text.push(',');
                }
                write!(text, "{key}=\"{label}\"").expect("write metric label");
            }
            if let Some((key, label)) = extra {
                if M != 0 {
                    text.push(',');
                }
                write!(text, "{key}=\"{label}\"").expect("write bucket label");
            }
            text.push('}');
        }
        writeln!(text, " {value}").expect("write metric value");
    }
}

/// A counter per label combination. Updates use the index of the label row
/// and are ignored when metrics are disabled.
pub struct Counter<const N: usize, const M: usize = 1> {
    family: Family<N, M>,
    values: [AtomicU64; N],
    sparse: bool,
}

impl<const N: usize, const M: usize> Counter<N, M> {
    pub const fn new(
        name: &'static str,
        help: &'static str,
        keys: [&'static str; M],
        labels: [[&'static str; M]; N],
    ) -> Self {
        Self {
            family: Family {
                name,
                help,
                keys,
                labels,
            },
            values: [const { AtomicU64::new(0) }; N],
            sparse: false,
        }
    }

    pub const fn new_sparse(
        name: &'static str,
        help: &'static str,
        keys: [&'static str; M],
        labels: [[&'static str; M]; N],
    ) -> Self {
        let mut counter = Self::new(name, help, keys, labels);
        counter.sparse = true;
        counter
    }

    #[inline]
    pub fn add(&self, index: usize, value: u64) {
        if metrics_enabled() && value != 0 {
            self.values[index].fetch_add(value, Relaxed);
        }
    }

    #[inline]
    pub fn increment(&self, index: usize) {
        self.add(index, 1);
    }

    pub fn get(&self, index: usize) -> u64 {
        self.values[index].load(Relaxed)
    }
}

impl<const N: usize, const M: usize> Export for Counter<N, M> {
    #[cfg(test)]
    fn series_limit(&self) -> usize {
        N
    }

    fn write(&self, text: &mut String) {
        self.family.header(text, "counter");
        for index in 0..N {
            let value = self.get(index);
            if !self.sparse || value != 0 {
                self.family.sample(text, index, "", None, value);
            }
        }
    }
}

const ABSENT: u64 = u64::MAX;

/// An absent gauge has no sample. The maximum `u64` is reserved for absence,
/// so writes saturate one below that value. Adjustments start from zero.
pub struct Gauge<const N: usize, const M: usize = 1> {
    family: Family<N, M>,
    values: [AtomicU64; N],
}

impl<const N: usize, const M: usize> Gauge<N, M> {
    pub const fn new(
        name: &'static str,
        help: &'static str,
        keys: [&'static str; M],
        labels: [[&'static str; M]; N],
    ) -> Self {
        Self {
            family: Family {
                name,
                help,
                keys,
                labels,
            },
            values: [const { AtomicU64::new(ABSENT) }; N],
        }
    }

    #[inline]
    pub fn set(&self, index: usize, value: u64) {
        if metrics_enabled() {
            self.values[index].store(value.min(ABSENT - 1), Relaxed);
        }
    }

    #[inline]
    pub fn clear(&self, index: usize) {
        self.values[index].store(ABSENT, Relaxed);
    }

    pub fn increase(&self, index: usize, value: u64) {
        if value != 0 {
            self.adjust(index, |current| {
                current.saturating_add(value).min(ABSENT - 1)
            });
        }
    }

    pub fn decrease(&self, index: usize, value: u64) {
        if value != 0 {
            self.adjust(index, |current| current.saturating_sub(value));
        }
    }

    fn adjust(&self, index: usize, update: impl Fn(u64) -> u64) {
        if metrics_enabled() {
            let _ = self.values[index].try_update(Relaxed, Relaxed, |current| {
                Some(update(if current == ABSENT { 0 } else { current }))
            });
        }
    }

    pub fn get(&self, index: usize) -> Option<u64> {
        let value = self.values[index].load(Relaxed);
        (value != ABSENT).then_some(value)
    }
}

impl<const N: usize, const M: usize> Export for Gauge<N, M> {
    #[cfg(test)]
    fn series_limit(&self) -> usize {
        N
    }

    fn write(&self, text: &mut String) {
        self.family.header(text, "gauge");
        for index in 0..N {
            if let Some(value) = self.get(index) {
                self.family.sample(text, index, "", None, value);
            }
        }
    }
}

const TIME_BOUNDS: [u64; 8] = [
    1_000_000,
    5_000_000,
    10_000_000,
    25_000_000,
    50_000_000,
    100_000_000,
    250_000_000,
    1_000_000_000,
];
const TIME_LABELS: [&str; 8] = [
    "0.001", "0.005", "0.01", "0.025", "0.05", "0.1", "0.25", "1",
];
const VALUE_BOUNDS: [u64; 8] = [1, 2, 4, 8, 16, 32, 128, 1024];
const VALUE_LABELS: [&str; 8] = ["1", "2", "4", "8", "16", "32", "128", "1024"];

/// A fixed set of cumulative buckets per label combination. Duration samples
/// use nanoseconds internally and seconds on export. [`ValueHistogram`]
/// retains the supplied integer units.
pub struct Histogram<const N: usize, const M: usize = 1, const VALUE: bool = false> {
    family: Family<N, M>,
    buckets: [[AtomicU64; 9]; N],
    sums: [AtomicU64; N],
}

pub type ValueHistogram<const N: usize, const M: usize = 1> = Histogram<N, M, true>;

impl<const N: usize, const M: usize, const VALUE: bool> Histogram<N, M, VALUE> {
    pub const fn new(
        name: &'static str,
        help: &'static str,
        keys: [&'static str; M],
        labels: [[&'static str; M]; N],
    ) -> Self {
        Self {
            family: Family {
                name,
                help,
                keys,
                labels,
            },
            buckets: [const { [const { AtomicU64::new(0) }; 9] }; N],
            sums: [const { AtomicU64::new(0) }; N],
        }
    }

    fn add_sample(&self, index: usize, sample: u64, bounds: &[u64; 8]) {
        if metrics_enabled() {
            let bucket = bounds.partition_point(|bound| *bound < sample);
            self.sums[index].fetch_add(sample, Relaxed);
            self.buckets[index][bucket].fetch_add(1, Relaxed);
        }
    }

    pub fn count(&self, index: usize) -> u64 {
        self.buckets[index]
            .iter()
            .map(|bucket| bucket.load(Relaxed))
            .sum()
    }
}

impl<const N: usize, const M: usize> Histogram<N, M> {
    #[inline]
    pub fn observe(&self, index: usize, duration: Duration) {
        self.add_sample(
            index,
            u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX),
            &TIME_BOUNDS,
        );
    }
}

impl<const N: usize, const M: usize> ValueHistogram<N, M> {
    #[inline]
    pub fn observe_value(&self, index: usize, value: u64) {
        self.add_sample(index, value, &VALUE_BOUNDS);
    }
}

impl<const N: usize, const M: usize, const VALUE: bool> Export for Histogram<N, M, VALUE> {
    #[cfg(test)]
    fn series_limit(&self) -> usize {
        N * (TIME_BOUNDS.len() + 3)
    }

    fn write(&self, text: &mut String) {
        self.family.header(text, "histogram");
        let labels = if VALUE { VALUE_LABELS } else { TIME_LABELS };
        for index in 0..N {
            let buckets = self.buckets[index]
                .each_ref()
                .map(|bucket| bucket.load(Relaxed));
            if buckets.iter().all(|&count| count == 0) {
                continue;
            }
            let mut count = 0;
            for (bucket, label) in buckets.into_iter().zip(labels.into_iter().chain(["+Inf"])) {
                count += bucket;
                self.family
                    .sample(text, index, "_bucket", Some(("le", label)), count);
            }
            self.family.sample(text, index, "_count", None, count);
            let sum = self.sums[index].load(Relaxed);
            if VALUE {
                self.family.sample(text, index, "_sum", None, sum);
            } else {
                let seconds = sum / 1_000_000_000;
                let nanos = sum % 1_000_000_000;
                self.family.sample(
                    text,
                    index,
                    "_sum",
                    None,
                    format_args!("{seconds}.{nanos:09}"),
                );
            }
        }
    }
}

/// Append enabled metric families to the supplied buffer. Producers can
/// update individual counters during export.
pub fn write_metrics(text: &mut String) {
    if metrics_enabled() {
        for family in consensus::FAMILIES
            .iter()
            .chain(network::FAMILIES)
            .chain(rpc::FAMILIES)
            .chain(execution::FAMILIES)
        {
            family.write(text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_histogram_has_cumulative_buckets_and_consistent_count() {
        let histogram = Histogram::<1>::new(
            "rustaxa_test_seconds",
            "Test duration",
            ["phase"],
            [["queue"]],
        );
        histogram.observe(0, Duration::from_millis(1));
        histogram.observe(0, Duration::from_millis(2));
        histogram.observe(0, Duration::from_secs(2));
        let mut text = String::new();
        histogram.write(&mut text);
        for expected in [
            "rustaxa_test_seconds_bucket{phase=\"queue\",le=\"0.001\"} 1",
            "rustaxa_test_seconds_bucket{phase=\"queue\",le=\"0.005\"} 2",
            "rustaxa_test_seconds_bucket{phase=\"queue\",le=\"+Inf\"} 3",
            "rustaxa_test_seconds_count{phase=\"queue\"} 3",
            "rustaxa_test_seconds_sum{phase=\"queue\"} 2.003000000",
        ] {
            assert!(text.lines().any(|line| line == expected), "{text}");
        }
    }

    #[test]
    fn performance_series_fit_the_fixed_schema_budget() {
        let bound: usize = consensus::FAMILIES
            .iter()
            .chain(network::FAMILIES)
            .chain(rpc::FAMILIES)
            .chain(execution::FAMILIES)
            .map(|family| family.series_limit())
            .sum();
        assert!(bound <= 1800, "performance series upper bound is {bound}");
    }

    #[test]
    fn gauge_distinguishes_unknown_from_drained() {
        let gauge = Gauge::<1, 0>::new("rustaxa_test", "Pending", [], [[]]);
        assert_eq!(gauge.get(0), None);
        gauge.increase(0, 2);
        gauge.decrease(0, 2);
        assert_eq!(gauge.get(0), Some(0));
        gauge.clear(0);
        assert_eq!(gauge.get(0), None);
    }
}
