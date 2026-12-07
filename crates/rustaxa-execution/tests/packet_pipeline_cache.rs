//! Measures signed-member verification cache use through the socket-free scheduler.

#![cfg(feature = "packet_pipeline_bench")]

#[allow(
    dead_code,
    reason = "The benchmark uses the remaining signed fixtures."
)]
#[path = "../benches/packet_pipeline_support/fixtures.rs"]
mod fixtures;

use std::time::Duration;

use anyhow::{Result, ensure};
use bytes::Bytes;
use fixtures::{Fixture, SenderPhase, transaction_packet};
use rustaxa_execution::production_owner::socket_host::benchmark::{
    BenchmarkAdmission, BenchmarkSink, Pipeline,
};
use rustaxa_network::packet::PacketType;
use rustaxa_types::{LegacyTransactionEnvelope, ethereum::NodeId};

const BATCH_SIZE: usize = 8;

#[test]
#[ignore = "Records verification cache counters for resident and oversized working sets."]
fn packet_pipeline_cache_diagnostics() -> Result<()> {
    for (case, batches, passes) in [("resident", 32, 72), ("over-capacity", 384, 2)] {
        let root = tempfile::tempdir()?;
        let fixture = Fixture::with_senders(root.path(), 16, 0)?;
        let application = fixture.open(&root.path().join("state"))?;
        let client = application.network_client();
        let driver = Pipeline::start(
            &application,
            BenchmarkSink::new(false),
            None,
            Duration::from_secs(600),
        )?;
        let peers = [
            driver.add_peer(NodeId::new([1; 64]))?,
            driver.add_peer(NodeId::new([2; 64]))?,
        ];
        let initial = driver.barrier(false)?;
        for pass in 0..passes {
            for batch in 0..batches {
                let sender = batch % 16;
                let first = (batch / 16) * BATCH_SIZE;
                let members = (first..first + BATCH_SIZE)
                    .map(|nonce| {
                        fixture.transaction_from(SenderPhase::Measured, sender, nonce as u64)
                    })
                    .collect::<Result<Vec<_>>>()?;
                // The same bytes arrive in a new allocation and from either peer.
                let input = Bytes::from(transaction_packet(&members, &[]));
                ensure!(
                    matches!(
                        peers[pass % peers.len()].submit(PacketType::TransactionPacket, input),
                        BenchmarkAdmission::Queued
                    ),
                    "cache diagnostic packet was not queued"
                );
                if batch % 16 == 15 {
                    driver.barrier(false)?;
                    driver.take_observations()?;
                }
            }
        }
        let end = driver.barrier(false)?;
        let stats = client.transaction_verification_cache_stats();
        let unique = (batches * BATCH_SIZE) as u64;
        let members = unique * passes as u64;
        ensure!(end.transaction_members.new - initial.transaction_members.new == unique);
        ensure!(
            end.transaction_members.known - initial.transaction_members.known == members - unique
        );
        ensure!(stats.hits + stats.misses == members);
        ensure!(stats.retained_entries <= 2_048);
        let maximum_entry_bytes = 4_096 + size_of::<LegacyTransactionEnvelope>();
        ensure!(stats.retained_bytes <= stats.retained_entries * maximum_entry_bytes);
        // Randomized placement changes the number of hits for a replay.
        ensure!(stats.misses >= unique);
        if unique > 2_048 {
            ensure!(stats.evictions > 0);
        }
        println!("{case} {stats:?}");
        driver.stop();
    }
    Ok(())
}
