use super::*;
use crate::peers::{PeerRef, SessionId};
use rustaxa_types::ethereum::NodeId;

fn source() -> PacketSource {
    PacketSource {
        peer: PeerRef::new(NodeId::new([1; 64]), SessionId(2)),
        capability_version: 6,
        packet_type: PacketType::DagBlockPacket,
        packet_id: 0,
    }
}

#[test]
fn lost_samples_never_hide_exact_counts() {
    let collector = Arc::new(PacketCollector::default());
    let source = source();
    let capture = collector.receive(&source).unwrap();
    let traces = collector.traces.lock().unwrap();
    collector.outcome(&source, PacketOutcome::DomainAccepted);
    capture.finish(PacketOutcome::DomainAccepted);
    drop(traces);
    let snapshot = collector.snapshot();
    let dag = snapshot
        .rows
        .iter()
        .find(|row| row.kind == "DagBlockPacket" && row.version == 6)
        .unwrap();
    assert_eq!(dag.received, 1);
    assert_eq!(dag.outcomes["domain_accepted"], 1);
    assert_eq!(snapshot.capture_drops, 1);
    assert!(snapshot.traces.is_empty());
}

#[test]
fn snapshots_read_receipts_after_their_admissions_and_outcomes() {
    let collector = Arc::new(PacketCollector::default());
    let source = source();
    let start = std::sync::Barrier::new(2);
    let mut received = 0;
    collector.snapshot();
    std::thread::scope(|scope| {
        let producer = scope.spawn(|| {
            start.wait();
            for _ in 0..10_000 {
                let capture = collector.receive(&source);
                collector.admitted(&source, 0);
                collector.outcome(&source, PacketOutcome::DomainAccepted);
                if let Some(capture) = capture {
                    capture.finish(PacketOutcome::DomainAccepted);
                }
            }
        });
        start.wait();
        loop {
            let done = producer.is_finished();
            let snapshot = collector.snapshot();
            let dag = snapshot
                .rows
                .iter()
                .find(|row| row.kind == "DagBlockPacket" && row.version == 6)
                .unwrap();
            assert!(dag.outcomes.get("domain_accepted").copied().unwrap_or(0) <= dag.admitted);
            assert!(dag.admitted <= dag.received);
            assert_eq!(dag.received_delta, dag.received - received);
            received = dag.received;
            if done {
                break;
            }
        }
        producer.join().unwrap();
    });
    assert_eq!(received, 10_000);
}

#[test]
fn trace_limits_keep_a_bounded_complete_prefix() {
    let collector = Arc::new(PacketCollector::default());
    let source = source();
    for _ in 0..(SAMPLE_LIMIT + 1) {
        let mut capture = collector.receive(&source).unwrap();
        for index in 0..=STAGE_LIMIT {
            let parent = (index > 0).then_some(0);
            assert_eq!(
                capture.stage("producer", "consumer", "decision", Instant::now(), parent),
                (index < STAGE_LIMIT).then_some(index),
            );
        }
        capture.finish(PacketOutcome::DomainAccepted);
        for _ in 1..SAMPLE_EVERY {
            assert!(collector.receive(&source).is_none());
        }
    }
    let snapshot = collector.snapshot();
    assert_eq!(snapshot.traces.len(), SAMPLE_LIMIT);
    assert_eq!(snapshot.capture_drops, (SAMPLE_LIMIT + 1) as u64);
    assert!(
        snapshot
            .traces
            .iter()
            .all(|trace| !trace.complete && trace.stages.len() == STAGE_LIMIT)
    );
    assert!(snapshot.traces[0].source.packet_id > (1 << 63));
}
