//! Records request durations by the method, IP, and connection labels.

use std::collections::BTreeMap;
use std::fmt::Write;

use super::exposition::{write_family, Label};
use super::Connection;

const NAME: &str = "jsonrpc_request_duration";
const MAX_DETAILED_HISTOGRAMS: usize = 4096;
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
pub(super) struct RequestDurations {
    detailed: BTreeMap<Connection, ByIp>,
    detailed_count: usize,
    overflow: BTreeMap<Connection, Histogram>,
}

impl RequestDurations {
    pub(super) fn observe<'a>(
        &mut self,
        connection: Connection,
        ip: &str,
        elapsed_micros: u128,
        methods: impl Iterator<Item = &'a [u8]>,
    ) {
        let by_ip = self.detailed.entry(connection).or_default();
        for method in methods {
            let method = String::from_utf8_lossy(method);
            let histogram = if let Some(existing) = by_ip
                .get_mut(ip)
                .and_then(|methods| methods.get_mut(method.as_ref()))
            {
                existing
            } else if self.detailed_count < MAX_DETAILED_HISTOGRAMS {
                self.detailed_count += 1;
                let methods = match by_ip.get_mut(ip) {
                    Some(methods) => methods,
                    None => by_ip.entry(ip.to_owned()).or_default(),
                };
                methods.entry(method.into_owned()).or_default()
            } else {
                self.overflow.entry(connection).or_default()
            };
            histogram.observe(elapsed_micros);
        }
    }

    pub(super) fn write(&self, text: &mut String) {
        if self.detailed_count == 0 {
            return;
        }
        write_family(text, NAME, "RPC request duration", "histogram");
        for (connection, by_ip) in &self.detailed {
            for (ip, by_method) in by_ip {
                for (method, histogram) in by_method {
                    histogram.write(
                        text,
                        format_args!(
                            r#"connection="{}",ip="{}",method="{}""#,
                            connection.label(),
                            Label(ip),
                            Label(method)
                        ),
                    );
                }
            }
            if let Some(histogram) = self.overflow.get(connection) {
                histogram.write(
                    text,
                    format_args!(r#"connection="{}",overflow="true""#, connection.label()),
                );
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

    fn write(&self, text: &mut String, labels: std::fmt::Arguments<'_>) {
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
