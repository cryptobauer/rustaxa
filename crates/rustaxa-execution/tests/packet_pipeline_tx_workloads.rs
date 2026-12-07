//! Checks transaction diagnostic fixtures through the native scheduler.

#![cfg(feature = "packet_pipeline_bench")]

#[path = "../benches/packet_pipeline_support/checks.rs"]
mod checks;
#[path = "../benches/packet_pipeline_support/fixtures.rs"]
mod fixtures;
#[allow(dead_code, reason = "The standalone benchmark writes result rows.")]
#[path = "../benches/packet_pipeline_support/results.rs"]
mod results;
#[allow(dead_code, reason = "The standalone benchmark runs multiple trials.")]
#[path = "../benches/packet_pipeline_support/workload.rs"]
mod workload;

use anyhow::{Context, Result};
use serde_json::{Value, json};
use workload::Options;

fn run(args: &str) -> Result<Value> {
    let options = Options::parse(args.split_whitespace().map(str::to_owned))?
        .context("Missing diagnostic options")?;
    let row = workload::run(&options, 1)?;
    assert_eq!(row["completion"]["outstanding_packet_slots"], 0);
    assert_eq!(row["completion"]["outstanding_payload_bytes"], 0);
    assert_eq!(row["useful_work"]["other_transaction_packet_members"], 0);
    Ok(row)
}

#[test]
fn warm_batches_hit_all_eight_members_for_each_sender_distribution() -> Result<()> {
    let same = run("--case tx-warm-known --groups 6 --senders 1 --sinks 2")?;
    let interleaved = run("--case tx-warm-known --groups 6 --senders 4 --sinks 2")?;
    let distinct = run("--case tx-warm-known --groups 6 --senders 8 --sinks 2")?;
    assert_eq!(
        same["first_batch_sender_indices"],
        json!([0, 0, 0, 0, 0, 0, 0, 0])
    );
    assert_eq!(
        interleaved["first_batch_sender_indices"],
        json!([0, 1, 2, 3, 0, 1, 2, 3])
    );
    assert_eq!(
        distinct["first_batch_sender_indices"],
        json!([0, 1, 2, 3, 4, 5, 6, 7])
    );
    assert_ne!(interleaved["fixture_keccak256"], same["fixture_keccak256"]);
    assert_ne!(
        interleaved["fixture_keccak256"],
        distinct["fixture_keccak256"]
    );
    assert_ne!(same["fixture_keccak256"], distinct["fixture_keccak256"]);
    for row in [same, interleaved, distinct] {
        assert_eq!(row["transaction_verification_cache"]["hits"], 48);
        assert_eq!(row["transaction_verification_cache"]["misses"], 0);
        assert_eq!(row["useful_work"]["new_transaction_packet_members"], 0);
        assert_eq!(row["useful_work"]["known_transaction_packet_members"], 48);
        assert_eq!(row["useful_work"]["acknowledged_transaction_members"], 16);
    }
    Ok(())
}

#[test]
fn fresh_and_mixed_batches_keep_member_outcomes_and_gossip_order() -> Result<()> {
    let fresh = run("--case tx-fresh --groups 6 --senders 8 --sinks 2")?;
    let mixed = run("--case tx-mixed --groups 6 --senders 8 --sinks 2")?;
    assert_eq!(
        fresh["first_batch_sender_indices"],
        json!([0, 1, 2, 3, 4, 5, 6, 7])
    );
    assert_eq!(fresh["transaction_verification_cache"]["hits"], 0);
    assert_eq!(fresh["transaction_verification_cache"]["misses"], 48);
    assert_eq!(fresh["useful_work"]["new_transaction_packet_members"], 48);
    assert_eq!(fresh["useful_work"]["known_transaction_packet_members"], 0);
    assert_eq!(fresh["useful_work"]["acknowledged_transaction_members"], 96);
    assert_eq!(mixed["useful_work"]["new_transaction_packet_members"], 24);
    assert_eq!(mixed["useful_work"]["known_transaction_packet_members"], 24);
    assert_eq!(mixed["useful_work"]["acknowledged_transaction_members"], 80);
    Ok(())
}

#[test]
fn cache_eviction_preserves_known_members() -> Result<()> {
    let row = run("--case tx-over-capacity-known --senders 1")?;
    assert_eq!(
        row["useful_work"]["known_transaction_packet_members"],
        3_072
    );
    assert!(
        row["transaction_verification_cache"]["misses"]
            .as_u64()
            .context("Missing cache misses")?
            >= 1_024
    );
    Ok(())
}
