//! Checks the DAG workload controls through the native benchmark entry point.

#![cfg(feature = "packet_pipeline_bench")]

#[allow(
    dead_code,
    reason = "The standalone benchmark uses the remaining fixture functions."
)]
#[path = "../benches/packet_pipeline_support/fixtures.rs"]
mod fixtures;

#[path = "../benches/packet_pipeline_support/checks.rs"]
mod checks;

#[allow(dead_code, reason = "The standalone benchmark writes the result rows.")]
#[path = "../benches/packet_pipeline_support/results.rs"]
mod results;

#[allow(dead_code, reason = "The standalone benchmark runs multiple trials.")]
#[path = "../benches/packet_pipeline_support/workload.rs"]
mod workload;

use anyhow::{Context, Result};
use serde_json::Value;
use workload::Options;

fn run(args: &str) -> Result<Value> {
    workload::run(
        &Options::parse(args.split_whitespace().map(str::to_owned))?
            .context("benchmark options")?,
        1,
    )
}

#[test]
fn dag_workloads_preserve_admission_relays_and_reservations() -> Result<()> {
    let repeated = run("--case dag-repeated --groups 6 --sinks 2 --collector")?;
    let fresh = run("--case dag-fresh --groups 4 --rate 100 --sinks 2")?;
    let mixed = run("--case dag-mixed --groups 4 --rate 100 --copies 3 --sinks 2")?;
    assert_eq!(repeated["useful_work"]["committed_dag_blocks"], 1);
    assert_eq!(repeated["useful_work"]["duplicate_dag_packets"], 5);
    assert_eq!(fresh["useful_work"]["committed_dag_blocks"], 4);
    assert_eq!(fresh["useful_work"]["duplicate_dag_packets"], 0);
    assert_eq!(mixed["useful_work"]["committed_dag_blocks"], 4);
    assert_eq!(mixed["useful_work"]["duplicate_dag_packets"], 8);
    assert_eq!(fresh["fixture_keccak256"], mixed["fixture_keccak256"]);
    assert_eq!(
        fresh["useful_work"]["stored_block_and_transaction_keccak256"],
        mixed["useful_work"]["stored_block_and_transaction_keccak256"]
    );
    assert_eq!(
        fresh["useful_work"]["delivery"]["wire_keccak256"],
        mixed["useful_work"]["delivery"]["wire_keccak256"]
    );
    assert_eq!(
        fresh["parameters"]["target_unique_dag_blocks_per_second"],
        100
    );
    assert_eq!(
        mixed["parameters"]["target_unique_dag_blocks_per_second"],
        100
    );
    assert_eq!(fresh["useful_work"]["attached_transaction_references"], 16);
    assert_eq!(
        fresh["useful_work"]["locally_resolved_transaction_references"],
        16
    );
    assert_eq!(fresh["useful_work"]["delivery"]["relays"], 12);
    for row in [repeated, fresh, mixed] {
        assert_eq!(row["completion"]["outstanding_packet_slots"], 0);
        assert_eq!(row["completion"]["outstanding_payload_bytes"], 0);
        assert_eq!(row["useful_work"]["delivery"]["repair_requests"], 0);
    }
    Ok(())
}
