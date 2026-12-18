//! Checks exact transaction gossip after bounded peer knowledge eviction.

#![cfg(feature = "packet_pipeline_bench")]

#[allow(dead_code, reason = "The fixture also supplies other packet cases.")]
#[path = "../benches/packet_pipeline_support/fixtures.rs"]
mod fixtures;

use std::time::Duration;

use anyhow::{Context, Result};
use bytes::Bytes;
use fixtures::{Fixture, transaction_packet};
use k256::ecdsa::SigningKey;
use rustaxa_execution::production_owner::socket_host::benchmark::{
    BenchmarkAdmission, BenchmarkSink, Pipeline,
};
use rustaxa_network::packet::PacketType;
use rustaxa_types::{ethereum::NodeId, keccak256};

fn identity(key: u8) -> NodeId {
    let key = SigningKey::from_slice(&[key; 32]).unwrap();
    let point = key.verifying_key().to_sec1_point(false);
    NodeId::new(point.as_bytes()[1..].try_into().unwrap())
}

#[test]
fn evicted_peer_knowledge_allows_exact_full_body_retry() -> Result<()> {
    let storage = tempfile::tempdir()?;
    let fixture = Fixture::new(storage.path())?;
    let application = fixture.open(&storage.path().join("memory"))?;
    let sink = BenchmarkSink::new(true);
    let driver = Pipeline::start(&application, sink.clone(), None, Duration::from_secs(3_600))?;
    let source = driver.add_peer(identity(2))?;
    let receiver = driver.add_peer(identity(3))?;
    let transaction = fixture.transaction(0)?;
    let hash = keccak256(&transaction);
    let packet = transaction_packet(&[transaction], &[]);
    assert!(matches!(
        source.submit(PacketType::TransactionPacket, Bytes::from(packet.clone())),
        BenchmarkAdmission::Queued
    ));
    driver.barrier(false)?;
    assert_eq!(
        application
            .query_client()
            .transaction_pool_status()?
            .queue_size,
        1
    );
    assert!(matches!(
        receiver.submit(
            PacketType::TransactionPacket,
            Bytes::from(transaction_packet(&[], &[hash]))
        ),
        BenchmarkAdmission::Queued
    ));
    driver.barrier(false)?;
    assert!(driver.peer_knows_transaction(receiver.peer(), hash.0)?);

    let mut hashes = Vec::with_capacity(19_660);
    let mut index = 0_u64;
    while hashes.len() < 19_660 {
        let filler = keccak256(&index.to_le_bytes());
        if filler != hash {
            hashes.push(filler);
        }
        index += 1;
    }
    for chunk in hashes[..19_659].chunks(5_000) {
        assert!(matches!(
            receiver.submit(
                PacketType::TransactionPacket,
                Bytes::from(transaction_packet(&[], chunk))
            ),
            BenchmarkAdmission::Queued
        ));
        driver.barrier(false)?;
    }
    assert!(driver.peer_knows_transaction(receiver.peer(), hash.0)?);
    assert!(matches!(
        receiver.submit(
            PacketType::TransactionPacket,
            Bytes::from(transaction_packet(&[], &hashes[19_659..]))
        ),
        BenchmarkAdmission::Queued
    ));
    driver.barrier(false)?;
    assert!(!driver.peer_knows_transaction(receiver.peer(), hash.0)?);
    assert_eq!(
        application
            .query_client()
            .transaction_pool_status()?
            .queue_size,
        1
    );

    sink.reset();
    driver.barrier(true)?;
    assert!(driver.peer_knows_transaction(receiver.peer(), hash.0)?);
    let retry = sink
        .snapshot()
        .packets
        .context("missing exact packet capture")?
        .into_iter()
        .filter(|item| item.peer == *receiver.peer() && item.kind == PacketType::TransactionPacket)
        .collect::<Vec<_>>();
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].payload, packet);
    driver.stop();
    Ok(())
}
