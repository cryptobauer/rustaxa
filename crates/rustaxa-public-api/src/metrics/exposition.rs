//! Text formatting for the Prometheus scrape response.

use std::fmt::{self, Display, Write};

use super::Gauges;

pub(super) fn write_gauges(text: &mut String, gauges: Gauges) {
    if let Some(status) = gauges.status {
        for (name, help, value) in [
            (
                "network_peers_count",
                "Count of peers that node is connected to",
                status.peers_count,
            ),
            (
                "network_discovered_peers_count",
                "Count of discovered peers",
                status.discovered_peers_count,
            ),
            (
                "network_syncing_duration_sec",
                "Time node is currently in sync state",
                status.syncing_duration_sec,
            ),
            ("pbft_period", "Current PBFT period", status.pbft_period),
            ("pbft_round", "Current PBFT round", status.pbft_round),
            ("pbft_step", "Current PBFT step", status.pbft_step),
            (
                "pbft_votes_count",
                "Current node votes count",
                status.pbft_votes_count,
            ),
        ] {
            write_gauge(text, name, help, value);
        }
    }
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
                "Number of transactions in block",
                block.timestamp,
            ),
        ] {
            write_gauge(text, name, help, value);
        }
    }
    if let Some(status) = gauges.status {
        write_gauge(
            text,
            "transaction_queue_transactions_count",
            "Transactions count in transactions queue",
            status.queue_transactions_count,
        );
        write_gauge(
            text,
            "transaction_queue_gas_price",
            "Current gas price",
            FloatValue(status.gas_price),
        );
    }
}

fn write_gauge(text: &mut String, name: &str, help: &str, value: impl Display) {
    write_family(text, name, help, "gauge");
    writeln!(text, "{name} {value}").unwrap();
}

pub(super) fn write_family(text: &mut String, name: &str, help: &str, metric_type: &str) {
    writeln!(text, "# HELP {name} {help}\n# TYPE {name} {metric_type}").unwrap();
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
