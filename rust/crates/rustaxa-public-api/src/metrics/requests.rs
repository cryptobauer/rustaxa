//! Records request durations by the method, IP, and connection labels.

use std::collections::BTreeMap;
use std::fmt::Write;

use super::exposition::{write_family, Label};
use super::Connection;

const NAME: &str = "jsonrpc_request_duration";
const BUCKETS: [u128; 5] = [1_000, 10_000, 100_000, 1_000_000, 10_000_000];

/// Follows the legacy scan, including its treatment of spaces and quotes.
/// This also finds methods in malformed messages and counts each batch item.
pub(super) fn methods(mut request: &[u8]) -> impl Iterator<Item = &[u8]> {
    const KEY: &[u8] = b"\"method\":";

    std::iter::from_fn(move || {
        let key_start = request
            .windows(KEY.len())
            .position(|window| window == KEY)?;
        let mut value = &request[key_start + KEY.len()..];
        while matches!(value.first(), Some(b' ' | b'"')) {
            value = &value[1..];
        }
        let end = value.iter().position(|byte| *byte == b'"')?;
        request = &value[end + 1..];
        Some(&value[..end])
    })
}

type ByMethod = BTreeMap<String, Histogram>;
type ByIp = BTreeMap<String, ByMethod>;

#[derive(Default)]
pub(super) struct RequestDurations(BTreeMap<Connection, ByIp>);

impl RequestDurations {
    pub(super) fn observe<'a>(
        &mut self,
        connection: Connection,
        ip: &str,
        elapsed_micros: u128,
        methods: impl Iterator<Item = &'a [u8]>,
    ) {
        let by_ip = self.0.entry(connection).or_default();
        let by_method = match by_ip.get_mut(ip) {
            Some(by_method) => by_method,
            None => by_ip.entry(ip.to_owned()).or_default(),
        };
        for method in methods {
            let method = String::from_utf8_lossy(method);
            if let Some(histogram) = by_method.get_mut(method.as_ref()) {
                histogram.observe(elapsed_micros);
            } else {
                let mut histogram = Histogram::default();
                histogram.observe(elapsed_micros);
                by_method.insert(method.into_owned(), histogram);
            }
        }
    }

    pub(super) fn write(&self, text: &mut String) {
        if self.0.is_empty() {
            return;
        }
        write_family(text, NAME, "RPC request duration", "histogram");
        for (connection, by_ip) in &self.0 {
            for (ip, by_method) in by_ip {
                for (method, histogram) in by_method {
                    histogram.write(text, *connection, ip, method);
                }
            }
        }
    }
}

#[derive(Default)]
struct Histogram {
    counts: [u64; BUCKETS.len() + 1],
    sum_micros: u128,
}

impl Histogram {
    fn observe(&mut self, elapsed_micros: u128) {
        let bucket = BUCKETS.partition_point(|bound| *bound < elapsed_micros);
        self.counts[bucket] += 1;
        self.sum_micros += elapsed_micros;
    }

    fn write(&self, text: &mut String, connection: Connection, ip: &str, method: &str) {
        let connection = connection.label();
        let ip = Label(ip);
        let method = Label(method);
        let labels = format_args!("connection=\"{connection}\",ip=\"{ip}\",method=\"{method}\"");
        let count: u64 = self.counts.iter().sum();
        writeln!(text, "{NAME}_count{{{labels}}} {count}").unwrap();
        writeln!(text, "{NAME}_sum{{{labels}}} {}", self.sum_micros).unwrap();

        let mut cumulative = 0;
        for (bucket, bound) in BUCKETS.iter().enumerate() {
            cumulative += self.counts[bucket];
            writeln!(
                text,
                "{NAME}_bucket{{{labels},le=\"{bound}\"}} {cumulative}"
            )
            .unwrap();
        }
        writeln!(text, "{NAME}_bucket{{{labels},le=\"+Inf\"}} {count}").unwrap();
    }
}
