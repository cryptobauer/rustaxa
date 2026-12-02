//! Text formatting for the Prometheus scrape response.

use std::fmt::{self, Display, Write};

use rustaxa_types::metrics::{DURATION_BUCKETS_SECONDS, DurationHistogram};

use super::Gauges;

pub(super) fn write_gauges(text: &mut String, gauges: &Gauges) {
    super::validator::write_legacy_status(text, &gauges.validator);
    if let Some(block) = gauges.finalized_block {
        for (name, help, value) in [
            (
                "pbft_block_number",
                "Number of the most recent block",
                block.number,
            ),
            (
                "pbft_block_transactions_count",
                "Number of transactions in block",
                block.transactions_count,
            ),
            (
                "pbft_block_timestamp",
                "Timestamp in the most recent block header, in Unix seconds",
                block.timestamp,
            ),
        ] {
            write_gauge(text, name, help, value);
        }
    }
    if let Some(pool) = gauges.validator.pool {
        super::validator::write_legacy_pool(text, pool);
    }
}

pub(super) fn write_gauge(text: &mut String, name: &str, help: &str, value: impl Display) {
    write_family(text, name, help, "gauge");
    writeln!(text, "{name} {value}").unwrap();
}

pub(super) fn write_family(text: &mut String, name: &str, help: &str, metric_type: &str) {
    writeln!(text, "# HELP {name} {help}\n# TYPE {name} {metric_type}").unwrap();
}

pub(super) fn write_counter(text: &mut String, name: &str, help: &str, value: u64) {
    write_family(text, name, help, "counter");
    writeln!(text, "{name} {value}").unwrap();
}

pub(super) fn write_histogram(
    text: &mut String,
    name: &str,
    labels: &str,
    histogram: &DurationHistogram,
) {
    let (labels, separator, suffix) = if labels.is_empty() {
        ("", "", String::new())
    } else {
        (labels, ",", format!("{{{labels}}}"))
    };
    for (bound, count) in DURATION_BUCKETS_SECONDS
        .into_iter()
        .zip(histogram.buckets())
    {
        writeln!(
            text,
            "{name}_bucket{{{labels}{separator}le=\"{bound}\"}} {count}"
        )
        .unwrap();
    }
    writeln!(
        text,
        "{name}_bucket{{{labels}{separator}le=\"+Inf\"}} {}",
        histogram.count()
    )
    .unwrap();
    writeln!(text, "{name}_sum{suffix} {}", histogram.sum_seconds()).unwrap();
    writeln!(text, "{name}_count{suffix} {}", histogram.count()).unwrap();
}

pub(super) struct FloatValue(pub(super) f64);

impl Display for FloatValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            value if value.is_nan() => formatter.write_str("Nan"),
            f64::INFINITY => formatter.write_str("+Inf"),
            f64::NEG_INFINITY => formatter.write_str("-Inf"),
            value => value.fmt(formatter),
        }
    }
}

pub(super) struct Label<'a>(pub(super) &'a str);

impl Display for Label<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for character in self.0.chars() {
            match character {
                '\n' => formatter.write_str("\\n")?,
                '\\' => formatter.write_str("\\\\")?,
                '"' => formatter.write_str("\\\"")?,
                other => formatter.write_char(other)?,
            }
        }
        Ok(())
    }
}
